//! Images from data URLs: project logos (`ProjectLogo.vue`) and bot pictures
//! (`BotAvatar.vue`), decoded once through the shared, content-addressed `rune::ImageCache`.

use rune::Image;

use super::AppState;

/// The image types a project logo or bot picture may carry (`projects/logo.rs`,
/// `app/Bots/BotAvatar.ts`).
const MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/svg+xml"];

/// Device pixels per point the images rasterise at: sharp on HiDPI, mipped down elsewhere.
const IMAGE_SCALE: f32 = 2.0;

impl AppState {
    /// Decode a `data:` image URL into a cached image drawn up to `size_pt` square.
    /// Returns `None` for anything that is not a supported image data URL; a pending
    /// image paints nothing until its decoder wakes the app.
    pub fn decode_data_url(&self, data_url: &str, size_pt: f32) -> Option<Image> {
        let (mime, bytes) = parse_data_url(data_url)?;
        let image = self.images.load_mime(bytes, &mime, size_pt, IMAGE_SCALE);
        image.error().is_none().then_some(image)
    }

    /// Rasterise SVG markup the app builds itself, such as a bot's face.
    pub fn svg_image(&self, svg: &str, size_pt: f32) -> Image {
        self.images
            .svg(svg.as_bytes().to_vec(), size_pt, IMAGE_SCALE)
    }
}

/// Split a `data:<mime>[;params][;base64],<payload>` URL into its MIME type and bytes.
pub(crate) fn parse_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let mut parts = meta.split(';');
    let mime = parts.next()?.trim().to_ascii_lowercase();
    if !MIMES.contains(&mime.as_str()) {
        return None;
    }
    let base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    let bytes = if base64 {
        decode_base64(&percent_decode(payload))?
    } else {
        percent_decode(payload)
    };
    (!bytes.is_empty()).then_some((mime, bytes))
}

/// Standard (and URL-safe) base64, ignoring whitespace and padding.
fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in input {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        acc = (acc << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// `%XX` escapes to bytes; anything else passes through.
fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1×1 opaque red PNG.
    const RED_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

    #[test]
    fn base64_round_trips_known_text() {
        assert_eq!(decode_base64(b"aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(decode_base64(b"YQ").unwrap(), b"a");
        assert!(decode_base64(b"a*b").is_none());
    }

    #[test]
    fn rejects_unsupported_or_malformed_urls() {
        assert!(parse_data_url("https://example.com/logo.png").is_none());
        assert!(parse_data_url("data:text/html;base64,PGI+").is_none());
        assert!(parse_data_url("data:image/png;base64").is_none());
    }

    #[test]
    fn decodes_png_and_svg_data_urls() {
        let s = AppState::live();
        let png = s.decode_data_url(RED_PNG, 32.0).expect("png");
        assert_eq!(png.wait(), Ok([1, 1]));

        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#123456"/></svg>"##;
        let utf8 = format!(
            "data:image/svg+xml;utf8,{}",
            svg.replace('#', "%23").replace('"', "%22")
        );
        let img = s.decode_data_url(&utf8, 16.0).expect("utf8 svg");
        assert!(img.wait().is_ok());

        let b64 = format!(
            "data:image/svg+xml;base64,{}",
            encode_base64(svg.as_bytes())
        );
        let img = s.decode_data_url(&b64, 16.0).expect("base64 svg");
        assert!(img.wait().is_ok());
    }

    fn encode_base64(bytes: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let v = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(A[(v >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}
