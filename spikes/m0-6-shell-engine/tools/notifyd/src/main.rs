//! Fake org.freedesktop.Notifications for the spike's private session bus.
//! Logs each Notify call and, a second later, "clicks" any notification that
//! offers a `default` action (ActionInvoked), to test click-to-navigate.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use zbus::blocking::connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;

struct Daemon { next: AtomicU32 }

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Daemon {
    #[allow(clippy::too_many_arguments)]
    async fn notify(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, app: String, _replaces: u32, _icon: String,
        summary: String, body: String, actions: Vec<String>, _hints: HashMap<String, OwnedValue>, _timeout: i32) -> u32 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        println!("NOTIFY id={id} app={app:?} summary={summary:?} body={body:?} actions={actions:?}");
        if actions.iter().any(|a| a == "default") {
            let emitter = emitter.to_owned();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(1));
                zbus::block_on(async {
                    let _ = Daemon::action_invoked(&emitter, id, "default").await;
                    let _ = Daemon::notification_closed(&emitter, id, 2).await;
                });
                println!("CLICKED id={id}");
            });
        }
        id
    }
    fn close_notification(&self, _id: u32) {}
    fn get_capabilities(&self) -> Vec<&str> { vec!["actions", "body"] }
    fn get_server_information(&self) -> (&str, &str, &str, &str) { ("fake", "m06", "0", "1.2") }
    #[zbus(signal)]
    async fn action_invoked(e: &SignalEmitter<'_>, id: u32, key: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn notification_closed(e: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
}

fn main() -> zbus::Result<()> {
    let _c = connection::Builder::session()?
        .name("org.freedesktop.Notifications")?
        .serve_at("/org/freedesktop/Notifications", Daemon { next: AtomicU32::new(0) })?
        .build()?;
    println!("ready");
    loop { std::thread::park(); }
}
