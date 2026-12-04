//! Web Push's two halves, over crates Patterm already has (ring, aes-gcm,
//! hmac, sha2): the message encryption of RFC 8291, `aes128gcm` from
//! RFC 8188, and the VAPID identification of RFC 8292.
//!
//! Keys are base64url without padding, as browsers and the TypeScript
//! server's `push-vapid.json` write them: a public key is the 65-byte
//! uncompressed P-256 point, a VAPID private key its 32-byte scalar.

use aes_gcm::aead::{AeadInOut as _, KeyInit as _};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use hmac::{Hmac, Mac as _};
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use sha2::Sha256;

/// The record size written in the header. A push carries one record, so
/// any size past the message works; this is the RFC's example.
const RECORD_SIZE: u32 = 4096;
/// What fits in the 4096 bytes every push service must accept, after the
/// 86-byte header, the padding delimiter and the 16-byte tag (RFC 8291 §4).
pub const MAX_PLAINTEXT: usize = 3993;
const PUBLIC_KEY_BYTES: usize = 65;
const AUTH_BYTES: usize = 16;
/// How long a VAPID token is good for; push services allow at most a day.
const TOKEN_SECONDS: i64 = 12 * 60 * 60;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WebPushError {
    #[error("the subscription's keys are not a P-256 public key and a 16-byte secret")]
    SubscriptionKeys,
    #[error("the push message is longer than a push service must accept")]
    TooLong,
    #[error("the VAPID keys don't make a P-256 key pair")]
    VapidKeys,
    #[error("the system's random number generator failed")]
    Random,
}

/// Checks a browser's `p256dh` and `auth` before they're saved, so a
/// subscription that could never be pushed to is refused at once.
pub fn check_subscription(p256dh: &str, auth: &str) -> Result<(), WebPushError> {
    subscription_keys(p256dh, auth).map(|_| ())
}

fn subscription_keys(p256dh: &str, auth: &str) -> Result<(Vec<u8>, Vec<u8>), WebPushError> {
    let public = BASE64URL
        .decode(p256dh.trim_end_matches('='))
        .map_err(|_| WebPushError::SubscriptionKeys)?;
    let auth = BASE64URL
        .decode(auth.trim_end_matches('='))
        .map_err(|_| WebPushError::SubscriptionKeys)?;
    if public.len() != PUBLIC_KEY_BYTES || public[0] != 0x04 || auth.len() != AUTH_BYTES {
        return Err(WebPushError::SubscriptionKeys);
    }
    Ok((public, auth))
}

/// Encrypts `plaintext` for one subscription: a fresh ECDH key pair and
/// salt for every message, so the body is the whole `aes128gcm` payload.
pub fn encrypt(p256dh: &str, auth: &str, plaintext: &[u8]) -> Result<Vec<u8>, WebPushError> {
    if plaintext.len() > MAX_PLAINTEXT {
        return Err(WebPushError::TooLong);
    }
    let (ua_public, auth) = subscription_keys(p256dh, auth)?;
    let rng = SystemRandom::new();
    let private =
        EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(|_| WebPushError::Random)?;
    let as_public = private
        .compute_public_key()
        .map_err(|_| WebPushError::Random)?
        .as_ref()
        .to_vec();
    // Rejects a point that isn't on the curve, as RFC 8291 §7 requires.
    let ecdh_secret = agreement::agree_ephemeral(
        private,
        &UnparsedPublicKey::new(&ECDH_P256, &ua_public),
        <[u8]>::to_vec,
    )
    .map_err(|_| WebPushError::SubscriptionKeys)?;
    let mut salt = [0u8; 16];
    rng.fill(&mut salt).map_err(|_| WebPushError::Random)?;
    Ok(seal(
        &ecdh_secret,
        &ua_public,
        &as_public,
        &auth,
        &salt,
        plaintext,
    ))
}

/// The content encryption key and nonce (RFC 8291 §3.4).
fn content_keys(
    ecdh_secret: &[u8],
    ua_public: &[u8],
    as_public: &[u8],
    auth: &[u8],
    salt: &[u8],
) -> ([u8; 16], [u8; 12]) {
    let key_info = [b"WebPush: info\0".as_slice(), ua_public, as_public].concat();
    let ikm = hkdf(auth, ecdh_secret, &key_info);
    let cek = hkdf(salt, &ikm, b"Content-Encoding: aes128gcm\0");
    let nonce = hkdf(salt, &ikm, b"Content-Encoding: nonce\0");
    let mut key = [0u8; 16];
    key.copy_from_slice(&cek[..16]);
    let mut iv = [0u8; 12];
    iv.copy_from_slice(&nonce[..12]);
    (key, iv)
}

/// One record: the header (salt, record size, the sender's public key as
/// the key ID), then the plaintext with its 0x02 delimiter, sealed.
fn seal(
    ecdh_secret: &[u8],
    ua_public: &[u8],
    as_public: &[u8],
    auth: &[u8],
    salt: &[u8; 16],
    plaintext: &[u8],
) -> Vec<u8> {
    let (key, iv) = content_keys(ecdh_secret, ua_public, as_public, auth, salt);
    let mut record = Vec::with_capacity(plaintext.len() + 1);
    record.extend_from_slice(plaintext);
    record.push(0x02);
    let tag = Aes128Gcm::new(&key.into())
        .encrypt_inout_detached(&Nonce::from(iv), b"", record.as_mut_slice().into())
        // Only for inputs past GCM's limit of 64 GiB.
        .expect("a push message is far below AES-GCM's limit");
    let mut body = Vec::with_capacity(86 + record.len() + 16);
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(u8::try_from(as_public.len()).expect("a P-256 point is 65 bytes"));
    body.extend_from_slice(as_public);
    body.extend_from_slice(&record);
    body.extend_from_slice(tag.as_slice());
    body
}

/// HKDF-SHA-256 with one block of output, all Web Push needs (RFC 5869).
fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let prk = hmac(salt, &[ikm]);
    hmac(&prk, &[info, &[0x01]])
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// The server's VAPID key pair.
pub struct Vapid {
    public_key: String,
    key: EcdsaKeyPair,
}

impl Vapid {
    /// Reads a saved pair, checking the public key is the private key's.
    pub fn from_base64(public_key: &str, private_key: &str) -> Result<Self, WebPushError> {
        let public = BASE64URL
            .decode(public_key.trim_end_matches('='))
            .map_err(|_| WebPushError::VapidKeys)?;
        let private = BASE64URL
            .decode(private_key.trim_end_matches('='))
            .map_err(|_| WebPushError::VapidKeys)?;
        let key = EcdsaKeyPair::from_private_key_and_public_key(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &private,
            &public,
            &SystemRandom::new(),
        )
        .map_err(|_| WebPushError::VapidKeys)?;
        Ok(Self {
            public_key: BASE64URL.encode(&public),
            key,
        })
    }

    /// A new pair as `(public, private)`, in `push-vapid.json`'s encoding.
    pub fn generate() -> Result<(String, String), WebPushError> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| WebPushError::Random)?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .map_err(|_| WebPushError::VapidKeys)?;
        // The scalar is the 32-byte OCTET STRING after ECPrivateKey's
        // version 1 (RFC 5915): `02 01 01 04 20`.
        let der = pkcs8.as_ref();
        let marker = [0x02, 0x01, 0x01, 0x04, 0x20];
        let start = der
            .windows(marker.len())
            .position(|window| window == marker)
            .map(|at| at + marker.len())
            .filter(|start| start + 32 <= der.len())
            .ok_or(WebPushError::VapidKeys)?;
        let public = BASE64URL.encode(pair.public_key().as_ref());
        let private = BASE64URL.encode(&der[start..start + 32]);
        // The pair must read back as itself, or the scalar was misread.
        let check = Self::from_base64(&public, &private)?;
        if check.key.public_key().as_ref() != pair.public_key().as_ref() {
            return Err(WebPushError::VapidKeys);
        }
        Ok((public, private))
    }

    pub fn public_key(&self) -> &str {
        &self.public_key
    }

    /// The `Authorization` header for a push to `audience`, the push
    /// service's origin: `vapid t=<ES256 JWT>, k=<public key>`.
    pub fn authorization(
        &self,
        audience: &str,
        subject: &str,
        now_seconds: i64,
    ) -> Result<String, WebPushError> {
        let header = BASE64URL.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = BASE64URL.encode(
            serde_json::json!({
                "aud": audience,
                "exp": now_seconds + TOKEN_SECONDS,
                "sub": subject,
            })
            .to_string(),
        );
        let signing_input = format!("{header}.{claims}");
        let signature = self
            .key
            .sign(&SystemRandom::new(), signing_input.as_bytes())
            .map_err(|_| WebPushError::Random)?;
        Ok(format!(
            "vapid t={signing_input}.{}, k={}",
            BASE64URL.encode(signature.as_ref()),
            self.public_key
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(base64url: &str) -> Vec<u8> {
        let compact: String = base64url.split_whitespace().collect();
        BASE64URL
            .decode(compact)
            .expect("the RFC's values are base64url")
    }

    /// RFC 8291 Appendix A: the intermediate values and the Section 5
    /// message, from the example's ECDH secret and salt.
    #[test]
    fn matches_rfc_8291_appendix_a() {
        let ua_public = bytes(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcx
             aOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        );
        let as_public = bytes(
            "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIg
             Dll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        let auth = bytes("BTBZMqHH6r4Tts7J_aSIgg");
        let salt: [u8; 16] = bytes("DGv6ra1nlYgDCS1FRnbzlw")
            .try_into()
            .expect("a 16-byte salt");
        let ecdh_secret = bytes("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
        let plaintext = bytes("V2hlbiBJIGdyb3cgdXAsIEkgd2FudCB0byBiZSBhIHdhdGVybWVsb24");
        assert_eq!(plaintext, b"When I grow up, I want to be a watermelon");

        let key_info = [b"WebPush: info\0".as_slice(), &ua_public, &as_public].concat();
        assert_eq!(
            key_info,
            bytes(
                "V2ViUHVzaDogaW5mbwAEJXGyvs3942BVGq8e0PTNNmwR zr5VX4m8t7GGpTM5FzFo7OLr4BhZe9MEebhuPI-OztV3
                 ylkYfpJGmQ22ggCLDgT-M_SrDepxkU21WCP3O1SUj0Ew
                 bZIHMtu5pZpTKGSCIA5Zent7wmC6HCJ5mFgJkuk5cwAv MBKiiujwa7t45ewP"
            )
        );
        assert_eq!(
            hmac(&auth, &[&ecdh_secret]).to_vec(),
            bytes("Snr3JMxaHVDXHWJn5wdC52WjpCtd2EIEGBykDcZW32k")
        );
        let ikm = hkdf(&auth, &ecdh_secret, &key_info);
        assert_eq!(
            ikm.to_vec(),
            bytes("S4lYMb_L0FxCeq0WhDx813KgSYqU26kOyzWUdsXYyrg")
        );
        assert_eq!(
            hmac(&salt, &[&ikm]).to_vec(),
            bytes("09_eUZGrsvxChDCGRCdkLiDXrReGOEVeSCdCcPBSJSc")
        );
        let (cek, nonce) = content_keys(&ecdh_secret, &ua_public, &as_public, &auth, &salt);
        assert_eq!(cek.to_vec(), bytes("oIhVW04MRdy2XN9CiKLxTg"));
        assert_eq!(nonce.to_vec(), bytes("4h_95klXJ5E_qnoN"));

        let body = seal(
            &ecdh_secret,
            &ua_public,
            &as_public,
            &auth,
            &salt,
            &plaintext,
        );
        assert_eq!(
            body[..86].to_vec(),
            bytes(
                "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z 9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml
                 mlMoZIIgDll6e3vCYLocInmYWAmS6Tlz AC8wEqKK6PBru3jl7A8"
            )
        );
        assert_eq!(
            body,
            bytes(
                "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml
                 mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT
                 pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
            )
        );
    }

    /// A generated pair reads back, and its token verifies with the public
    /// key a push service would use.
    #[test]
    fn vapid_tokens_verify() {
        let (public, private) = Vapid::generate().expect("a pair generates");
        let vapid = Vapid::from_base64(&public, &private).expect("the pair reads back");
        let header = vapid
            .authorization(
                "https://fcm.googleapis.com",
                "mailto:patterm@localhost",
                1_000,
            )
            .expect("a token signs");
        let (token, key) = header
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .expect("the header is vapid t=..., k=...");
        assert_eq!(key, public);
        let (signing_input, signature) = token.rsplit_once('.').expect("a JWT has a signature");
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            bytes(&public),
        )
        .verify(signing_input.as_bytes(), &bytes(signature))
        .expect("the signature verifies");
        let claims: serde_json::Value = serde_json::from_slice(&bytes(
            signing_input.split_once('.').expect("a JWT has claims").1,
        ))
        .expect("the claims are JSON");
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        assert_eq!(claims["exp"], 1_000 + TOKEN_SECONDS);
        assert!(Vapid::from_base64(&public, &BASE64URL.encode([7u8; 32])).is_err());
    }

    #[test]
    fn refuses_bad_subscription_keys() {
        let auth = BASE64URL.encode([1u8; 16]);
        assert_eq!(
            check_subscription(&BASE64URL.encode([4u8; 64]), &auth),
            Err(WebPushError::SubscriptionKeys)
        );
        // On the right curve's encoding but not on the curve.
        let mut off_curve = [0u8; 65];
        off_curve[0] = 0x04;
        assert_eq!(
            encrypt(&BASE64URL.encode(off_curve), &auth, b"x"),
            Err(WebPushError::SubscriptionKeys)
        );
    }
}
