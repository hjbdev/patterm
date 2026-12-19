//! An agent's secrets: what it asked for, what it was given, and the form that answers it
//! (`ContextSecrets.vue`, `SecretFormPopover.vue`).
//!
//! The list never holds a value. The only values here are the ones being typed: they live in
//! the form, go out in one `patterm:secrets:save`, and are dropped when the form closes or
//! the agent changes. The form never opens by itself, so typing meant for the agent can't
//! land in it.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::secrets::{
    InjectionPlace, RemoveSecret, SaveSecret, SecretInjection, SecretKind, SecretLogin,
    SecretStatus, SecretUse, SecretValue, SecretValues, SessionSecret, SessionSecrets,
};
use rune::TextEdit;
use serde_json::Value;

use super::{AppState, ConnState, Tab, context, url_encode_component};
use crate::net::NetCommand;

/// How many days a new value can last, as the server allows (`LIFETIME_DAYS` in
/// `secrets/mod.rs`).
pub const LIFETIMES: [u32; 5] = [1, 7, 30, 90, 365];

/// The uses a kind of secret can have, the safest first.
pub fn uses_for(kind: SecretKind) -> &'static [SecretUse] {
    match kind {
        SecretKind::ApiKey => &[SecretUse::Proxy, SecretUse::Env, SecretUse::Browser],
        SecretKind::Login => &[SecretUse::Browser, SecretUse::Env],
    }
}

/// A secret being filled, edited or added. It has no `Debug`, so a typed value can't be
/// printed with it.
pub struct SecretForm {
    /// The secret being answered, or `None` for a new one.
    pub secret: Option<SessionSecret>,
    pub kind: SecretKind,
    pub name: TextEdit,
    pub value: TextEdit,
    pub username: TextEdit,
    pub password: TextEdit,
    pub hosts: TextEdit,
    pub uses: Vec<SecretUse>,
    pub lifetime_days: u32,
    pub place: InjectionPlace,
    pub header: TextEdit,
    pub prefix: TextEdit,
    pub error: Option<String>,
}

impl Default for SecretForm {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SecretForm {
    fn new(secret: Option<SessionSecret>) -> Self {
        let found = secret.as_ref();
        let injection = found.and_then(|s| s.injection.as_ref());
        Self {
            kind: found.map_or(SecretKind::ApiKey, |s| s.kind),
            name: TextEdit::new(found.map_or("", |s| s.name.as_str())),
            value: TextEdit::new(""),
            username: TextEdit::new(""),
            password: TextEdit::new(""),
            hosts: TextEdit::new(found.map(|s| s.allowed_hosts.join(", ")).unwrap_or_default()),
            uses: found.map_or_else(|| vec![SecretUse::Proxy], |s| s.uses.clone()),
            lifetime_days: LIFETIMES[0],
            place: injection.map_or(InjectionPlace::Header, |i| i.place),
            header: TextEdit::new(injection.map_or("Authorization", |i| i.name.as_str())),
            prefix: TextEdit::new(injection.map_or("Bearer ", |i| i.prefix.as_str())),
            error: None,
            secret,
        }
    }

    /// Whether the agent is waiting for this one.
    pub fn requested(&self) -> bool {
        self.secret.as_ref().is_some_and(|s| s.status == SecretStatus::Requested)
    }

    /// A ready secret keeps its stored value unless a new one is typed.
    pub fn keeping(&self) -> bool {
        self.secret
            .as_ref()
            .is_some_and(|s| s.status == SecretStatus::Ready && s.kind == self.kind)
    }

    pub fn entered(&self) -> bool {
        match self.kind {
            SecretKind::ApiKey => !self.value.text.is_empty(),
            SecretKind::Login => !self.password.text.is_empty(),
        }
    }

    pub fn ready(&self) -> bool {
        !self.name.text.trim().is_empty()
            && !self.uses.is_empty()
            && (self.entered() || self.keeping())
    }

    pub fn set_kind(&mut self, kind: SecretKind) {
        self.kind = kind;
        let allowed = uses_for(kind);
        self.uses.retain(|used| allowed.contains(used));
        if self.uses.is_empty() {
            self.uses.push(allowed[0]);
        }
    }

    pub fn toggle_use(&mut self, used: SecretUse) {
        match self.uses.iter().position(|u| *u == used) {
            Some(at) => {
                self.uses.remove(at);
            }
            None => self.uses.push(used),
        }
    }

    fn request(&self, process_id: &str) -> SaveSecret {
        let values = self.entered().then(|| match self.kind {
            SecretKind::ApiKey => SecretValues::Value(SecretValue {
                value: self.value.text.to_string(),
            }),
            SecretKind::Login => SecretValues::Login(SecretLogin {
                username: self.username.text.to_string(),
                password: self.password.text.to_string(),
            }),
        });
        let header = self.header.text.trim();
        SaveSecret {
            process_id: process_id.to_owned(),
            secret_id: self.secret.as_ref().map(|s| s.id.clone()),
            name: self.name.text.trim().to_owned(),
            kind: self.kind,
            values,
            lifetime_days: self.lifetime_days,
            allowed_hosts: self
                .hosts
                .text
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|host| !host.is_empty())
                .map(str::to_owned)
                .collect(),
            uses: self.uses.clone(),
            injection: self.uses.contains(&SecretUse::Proxy).then(|| SecretInjection {
                place: self.place,
                name: if header.is_empty() {
                    "Authorization"
                } else {
                    header
                }
                .to_owned(),
                prefix: self.prefix.text.to_string(),
            }),
        }
    }
}

#[derive(Default)]
pub struct SecretsState {
    /// The agent the list belongs to.
    process: Option<String>,
    list: Option<SessionSecrets>,
    reads: u64,
    /// Boxed to keep the app state, which is moved by value, small.
    pub form: Box<SecretForm>,
    pub form_open: bool,
    /// The save or removal the form is waiting for.
    pending: Option<u64>,
    sent: u64,
}

impl SecretsState {
    pub fn secrets(&self) -> &[SessionSecret] {
        self.list.as_ref().map_or(&[], |list| &list.secrets)
    }

    pub fn requested(&self) -> usize {
        self.secrets().iter().filter(|s| s.status == SecretStatus::Requested).count()
    }

    /// Whether the vault key is only as safe as a file on the agent's machine.
    pub fn key_in_file(&self) -> bool {
        self.list.as_ref().is_some_and(|list| !list.keyring_protected)
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

/// What a row says after the name: why it's needed, or how the agent may use it and until when.
pub fn detail(secret: &SessionSecret) -> String {
    if secret.status == SecretStatus::Requested {
        return if secret.purpose.is_empty() {
            "Needs you".to_owned()
        } else {
            format!("Needs you · {}", secret.purpose)
        };
    }
    let uses: Vec<_> = secret
        .uses
        .iter()
        .map(|used| match used {
            SecretUse::Proxy => "Proxy",
            SecretUse::Env => "Commands",
            SecretUse::Browser => "Browser",
        })
        .collect();
    let until = secret
        .expires_at
        .as_deref()
        .map(|at| format!("until {}", context::short_time(at)));
    [
        uses.join(", "),
        secret.allowed_hosts.join(", "),
        until.unwrap_or_default(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

impl AppState {
    /// The agent whose secrets show: the selected bot on the Bots tab, else the open agent.
    pub fn secrets_owner(&self) -> Option<&str> {
        if self.tab == Tab::Bots {
            self.bots.selected().and_then(|bot| bot.process_id.as_deref())
        } else {
            self.active_agent_process_id()
        }
    }

    /// Follow the open agent. Leaving it closes the form and drops anything typed in it.
    pub(crate) fn secrets_follow(&mut self) -> bool {
        if self.secrets.process.as_deref() == self.secrets_owner() {
            return false;
        }
        let owner = self.secrets_owner().map(str::to_owned);
        self.secrets.process = owner;
        self.secrets.list = None;
        self.close_secret_form();
        self.read_secrets();
        true
    }

    pub(crate) fn read_secrets(&mut self) {
        self.secrets.reads = self.secrets.reads.wrapping_add(1);
        if self.conn != ConnState::Live {
            return;
        }
        let (Some(net), Some(process)) = (&self.net, &self.secrets.process) else {
            return;
        };
        net.send(NetCommand::HttpGet {
            id: format!("secrets:list:{}", self.secrets.reads),
            path: format!("/api/processes/{}/secrets", url_encode_component(process)),
        });
    }

    pub(crate) fn secrets_on_data_changed(&mut self, payload: &Value) {
        let topics: Vec<ChangeTopic> =
            serde_json::from_value(payload["topics"].clone()).unwrap_or_default();
        if topics.contains(&ChangeTopic::Secrets) {
            self.read_secrets();
        }
    }

    /// A paired host announces a request or an answer only through its notifications.
    pub(crate) fn secrets_on_notifications_changed(&mut self) {
        if self.secrets.process.as_deref().is_some_and(|id| id.contains(':')) {
            self.read_secrets();
        }
    }

    pub(crate) fn secrets_on_disconnect(&mut self) {
        if self.secrets.pending.take().is_some() {
            self.secrets.form.error = Some(
                "The connection dropped before Patterm heard back. Check the list before trying again."
                    .into(),
            );
        }
    }

    /// Open the form on one of the listed secrets, or on a new one with `None`.
    pub fn open_secret_form(&mut self, secret_id: Option<&str>) {
        let secret = match secret_id {
            Some(id) => match self.secrets.secrets().iter().find(|s| s.id == id) {
                Some(secret) => Some(secret.clone()),
                None => return,
            },
            None => None,
        };
        self.close_context_popover();
        *self.secrets.form = SecretForm::new(secret);
        self.secrets.form_open = true;
        self.secrets.pending = None;
    }

    pub fn close_secret_form(&mut self) {
        *self.secrets.form = SecretForm::default();
        self.secrets.form_open = false;
        self.secrets.pending = None;
    }

    pub fn save_secret(&mut self) {
        let Some(process) = self.secrets.process.clone() else {
            return;
        };
        if self.secrets.form.ready() {
            let request = self.secrets.form.request(&process);
            self.send_secret("patterm:secrets:save", serde_json::to_value(request));
        }
    }

    /// Decline a request, or forget a stored secret.
    pub fn remove_secret(&mut self) {
        let Some(process_id) = self.secrets.process.clone() else {
            return;
        };
        if let Some(secret) = &self.secrets.form.secret {
            let request = RemoveSecret {
                process_id,
                secret_id: secret.id.clone(),
                note: None,
            };
            self.send_secret("patterm:secrets:remove", serde_json::to_value(request));
        }
    }

    fn send_secret(&mut self, channel: &str, request: serde_json::Result<Value>) {
        if !self.secrets.form_open || self.secrets.busy() {
            return;
        }
        let ready = self.can_mutate();
        let (true, Some(net), Ok(arguments)) = (ready, &self.net, request) else {
            self.secrets.form.error =
                Some("Not connected. Try again once Patterm reconnects.".into());
            return;
        };
        self.secrets.sent = self.secrets.sent.wrapping_add(1);
        self.secrets.pending = Some(self.secrets.sent);
        self.secrets.form.error = None;
        net.send(NetCommand::Rpc {
            id: format!("secrets:send:{}", self.secrets.sent),
            tool: channel.to_owned(),
            arguments,
        });
    }

    /// Route a reply whose id starts with `secrets:`.
    pub(crate) fn secrets_on_net_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some((kind, serial)) = id.strip_prefix("secrets:").and_then(|id| id.split_once(':'))
        else {
            return;
        };
        let Ok(serial) = serial.parse::<u64>() else {
            return;
        };
        match kind {
            "list" if serial == self.secrets.reads && ok => {
                self.secrets.list = result.and_then(|value| serde_json::from_value(value).ok());
            }
            "send" => {
                self.read_secrets();
                if self.secrets.pending != Some(serial) {
                    return;
                }
                self.secrets.pending = None;
                if ok {
                    self.close_secret_form();
                    return;
                }
                let message = error.unwrap_or_else(|| "Patterm couldn’t save that.".into());
                self.secrets.form.error = Some(if message.contains("Take control") {
                    "Another window controls this agent. Take control of it, then try again.".into()
                } else {
                    message
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn secret(status: &str) -> Value {
        json!({
            "id": "secret_1", "project_id": "p", "session_id": "s", "name": "stripe_test",
            "kind": "api_key", "purpose": "Run the tests", "status": status,
            "allowed_hosts": ["api.stripe.com"], "uses": ["proxy"], "injection": null,
            "expires_at": null, "created_at": "t", "updated_at": "t",
        })
    }

    fn listed(status: &str) -> AppState {
        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        assert!(app.secrets_follow());
        let id = format!("secrets:list:{}", app.secrets.reads);
        let list = json!({ "secrets": [secret(status)], "keyring_protected": true });
        app.secrets_on_net_reply(&id, true, Some(list), None);
        assert_eq!(app.secrets.secrets().len(), 1);
        app
    }

    #[test]
    fn a_request_is_answered_with_what_was_typed() {
        let mut app = listed("requested");
        assert_eq!(app.secrets.requested(), 1);
        app.open_secret_form(Some("secret_1"));
        assert!(!app.secrets.form.ready(), "a request needs a value");
        app.secrets.form.value = TextEdit::new("sk_test");
        app.secrets.form.hosts = TextEdit::new("api.stripe.com, files.stripe.com");
        app.secrets.form.lifetime_days = 30;
        assert!(app.secrets.form.ready());
        assert_eq!(
            serde_json::to_value(app.secrets.form.request("process_1")).unwrap(),
            json!({
                "process_id": "process_1", "secret_id": "secret_1", "name": "stripe_test",
                "kind": "api_key", "values": { "value": "sk_test" }, "lifetime_days": 30,
                "allowed_hosts": ["api.stripe.com", "files.stripe.com"], "uses": ["proxy"],
                "injection": { "in": "header", "name": "Authorization", "prefix": "Bearer " },
            })
        );
    }

    #[test]
    fn a_stored_secret_keeps_its_value_until_a_new_one_is_typed() {
        let mut app = listed("ready");
        app.open_secret_form(Some("secret_1"));
        assert!(app.secrets.form.ready());
        assert!(app.secrets.form.request("process_1").values.is_none());
        // A login can't keep an API key's value, nor go through the proxy.
        app.secrets.form.set_kind(SecretKind::Login);
        assert!(!app.secrets.form.ready());
        assert_eq!(app.secrets.form.uses, [SecretUse::Browser]);
        app.secrets.form.password = TextEdit::new("hunter2");
        let request = app.secrets.form.request("process_1");
        assert!(matches!(request.values, Some(SecretValues::Login(_))));
        assert!(request.injection.is_none());
    }

    #[test]
    fn typed_values_go_with_the_form_or_the_agent() {
        let mut app = listed("requested");
        app.open_secret_form(Some("secret_1"));
        app.secrets.form.value = TextEdit::new("sk_test");
        app.close_secret_form();
        assert!(app.secrets.form.value.text.is_empty());

        app.open_secret_form(Some("secret_1"));
        app.secrets.form.value = TextEdit::new("sk_test");
        app.selected_session_id = None;
        assert!(app.secrets_follow());
        assert!(!app.secrets.form_open);
        assert!(app.secrets.form.value.text.is_empty());
        assert!(app.secrets.secrets().is_empty());
    }

    #[test]
    fn a_refused_answer_keeps_what_was_typed() {
        let mut app = listed("requested");
        app.open_secret_form(Some("secret_1"));
        app.secrets.form.value = TextEdit::new("sk_test");
        app.secrets.pending = Some(7);
        app.secrets_on_net_reply("secrets:send:6", true, None, None);
        assert!(app.secrets.form_open, "an older reply settles nothing");
        app.secrets_on_net_reply("secrets:send:7", false, None, Some("hosts: at most 20".into()));
        assert!(app.secrets.form_open && !app.secrets.busy());
        assert_eq!(app.secrets.form.value.text, "sk_test");
        assert_eq!(app.secrets.form.error.as_deref(), Some("hosts: at most 20"));

        app.secrets.pending = Some(8);
        app.secrets_on_disconnect();
        assert!(!app.secrets.busy() && app.secrets.form.error.is_some());
        assert_eq!(app.secrets.form.value.text, "sk_test");

        app.secrets.pending = Some(9);
        app.secrets_on_net_reply("secrets:send:9", true, Some(json!({ "ok": true })), None);
        assert!(!app.secrets.form_open);
    }

    #[test]
    fn an_older_list_is_dropped() {
        let mut app = listed("requested");
        let stale = format!("secrets:list:{}", app.secrets.reads);
        app.read_secrets();
        app.secrets_on_net_reply(
            &stale,
            true,
            Some(json!({ "secrets": [], "keyring_protected": true })),
            None,
        );
        assert_eq!(app.secrets.secrets().len(), 1);
    }
}
