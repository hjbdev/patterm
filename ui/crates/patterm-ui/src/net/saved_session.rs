//! The sign-in cookie kept between launches in the system keyring (the Secret Service on
//! Linux), one entry per server origin. Without a keyring, or while it stays locked, the
//! sign-in lasts only for this run: the cookie is never written to a plain file or a log.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::credentials::{CredentialError, Credentials};
use tokio::sync::Mutex;

use super::is_session_cookie;

const SERVICE: &str = "com.patterm.Patterm.session";

#[derive(Clone)]
pub(super) struct SavedSession {
    store: Credentials,
    origin: String,
    /// Cleared on the first failure, so a declined unlock is not asked again this run.
    usable: Arc<AtomicBool>,
    /// What the keyring holds, as far as this run knows. Held through each call, so a sign-in
    /// made while the first read waits for an unlock is saved after it, not alongside.
    saved: Arc<Mutex<Option<String>>>,
}

impl SavedSession {
    pub(super) fn new(origin: String) -> Self {
        let store = if cfg!(test) {
            Credentials::memory()
        } else {
            Credentials::system()
        };
        Self {
            store,
            origin,
            usable: Arc::new(AtomicBool::new(true)),
            saved: Arc::default(),
        }
    }

    /// Runs a blocking keyring call off the network thread: it can wait for an unlock prompt.
    async fn run<T: Send + 'static>(
        &self,
        call: impl FnOnce(&Credentials, &str) -> Result<T, CredentialError> + Send + 'static,
    ) -> Option<T> {
        if !self.usable.load(Ordering::Relaxed) {
            return None;
        }
        let this = self.clone();
        let result = tokio::task::spawn_blocking(move || call(&this.store, &this.origin)).await;
        match result {
            Ok(Ok(value)) => Some(value),
            Ok(Err(why)) => {
                self.usable.store(false, Ordering::Relaxed);
                eprintln!("patterm-ui: the sign-in is kept for this run only: {why}");
                None
            }
            Err(_) => None,
        }
    }

    pub(super) async fn load(&self) -> Option<String> {
        let mut saved = self.saved.lock().await;
        *saved = self.run(read).await.flatten();
        saved.clone()
    }

    /// Makes the keyring follow the live session. A session that ended removes only its own
    /// entry, never a newer sign-in another window saved.
    pub(super) async fn save(&self, after: Option<String>) {
        let mut saved = self.saved.lock().await;
        if *saved == after {
            return;
        }
        let before = std::mem::replace(&mut *saved, after.clone());
        self.run(move |store, origin| match after {
            Some(cookie) => store.write_account(SERVICE, origin, cookie.as_bytes()),
            None => {
                if read(store, origin)? == before {
                    store.delete_account(SERVICE, origin)?;
                }
                Ok(())
            }
        })
        .await;
    }
}

/// The saved cookie. A damaged or foreign value counts as none.
fn read(store: &Credentials, origin: &str) -> Result<Option<String>, CredentialError> {
    Ok(store
        .read_account(SERVICE, origin)?
        .and_then(|found| String::from_utf8(found.secret().to_vec()).ok())
        .filter(|cookie| is_session_cookie(cookie)))
}
