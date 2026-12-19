//! An agent's secrets as rows, and the dialog that fills, edits or adds one. Rows and the
//! dialog never show a stored value: only what each secret is for and how it may be used.

use patterm_protocol::secrets::{
    InjectionPlace, SecretKind, SecretStatus, SecretUse, SessionSecret,
};
use rune::{Color, El, TextEdit, TextStyle, col, icon, row, text};
use rune_kit::{Kit, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::state::secrets::{LIFETIMES, detail, uses_for};

const DIALOG_W: f32 = 440.0;

/// One secret: its name, then why it's needed or how it may be used.
pub(crate) fn secret_row(secret: &SessionSecret, prefix: &str, dense: bool, mobile: bool) -> El {
    let c = ds::c();
    let id = secret.id.clone();
    let requested = secret.status == SecretStatus::Requested;
    let line = detail(secret);
    row()
        .key(format!("{prefix}-{}", secret.id))
        .role("button")
        .label(format!("{}, {line}", secret.name))
        .help(line.clone())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 44.0 } else { 0.0 })
        .px(8.0)
        .py(if dense { 4.0 } else { 6.0 })
        .gap(10.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_secret_form(Some(&id));
        })
        .child(icon(&icons::KEY_ROUND, 14.0).color(c.text_muted))
        .child(
            text(secret.name.clone())
                .font(TextStyle::new(12.0, 500.0).mono().lh(20.0))
                .color(c.primary)
                .shrink()
                .min_w(0.0)
                .max_w(176.0)
                .truncate(),
        )
        .child(
            text(line)
                .font(ty::caption())
                .color(if requested { c.primary } else { c.text_muted })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn input(
    value: &TextEdit,
    label: &'static str,
    placeholder: &'static str,
    secure: bool,
    on_edit: impl Fn(&mut AppState) -> &mut TextEdit + Clone + 'static,
    k: &Kit,
) -> El {
    let field = TextInput::new(value)
        .placeholder(placeholder)
        .label(label)
        .width(None)
        .height(32.0)
        .on_edit(on_edit)
        .on_submit(|st: &mut AppState, _| st.save_secret());
    if secure { field.secure() } else { field }.build(k)
}

fn use_text(used: SecretUse) -> (&'static str, &'static str) {
    match used {
        SecretUse::Proxy => (
            "Through the proxy",
            "Patterm adds it to requests to these hosts. The agent never sees it.",
        ),
        SecretUse::Env => ("In commands", "Commands get it, so the agent can read it."),
        SecretUse::Browser => {
            ("In the browser", "Typed into these sites, whose pages can read it.")
        }
    }
}

/// The form, for a request, a stored secret or a new one.
pub(crate) fn mount_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    if !s.secrets.form_open {
        return;
    }
    let c = ds::c();
    let form = &s.secrets.form;
    let keeping = form.keeping();
    let login = form.kind == SecretKind::Login;

    // The dialog's scroll area clips at its edge, which would shave the controls' borders.
    let mut body = col().w_full().min_w(0.0).px(1.0).py(1.0).gap(12.0);
    if form.secret.is_none() {
        body = body.child(
            input(
                &form.name,
                "Name",
                "Name, such as stripe_test",
                false,
                |st| &mut st.secrets.form.name,
                k,
            )
            .key("secret-name"),
        );
    }
    body = body.child(
        forms::segmented(
            &["API key", "Login"],
            None,
            Some(usize::from(login)),
            "Secret type",
            |st: &mut AppState, at, _| {
                st.secrets.form.set_kind(if at == 1 {
                    SecretKind::Login
                } else {
                    SecretKind::ApiKey
                });
            },
            k,
        )
        .key("secret-kind"),
    );
    body = if login {
        body.child(
            input(
                &form.username,
                "Username",
                if keeping {
                    "Username (unchanged)"
                } else {
                    "Username"
                },
                false,
                |st| &mut st.secrets.form.username,
                k,
            )
            .key("secret-username"),
        )
        .child(
            input(
                &form.password,
                "Password",
                if keeping {
                    "Password (unchanged)"
                } else {
                    "Password"
                },
                true,
                |st| &mut st.secrets.form.password,
                k,
            )
            .key("secret-password"),
        )
    } else {
        body.child(
            input(
                &form.value,
                "Secret value",
                if keeping {
                    "Unchanged"
                } else {
                    "Paste the key"
                },
                true,
                |st| &mut st.secrets.form.value,
                k,
            )
            .key("secret-value"),
        )
    };
    let (hosts, example) = if login {
        ("Sites", "such as github.com")
    } else {
        ("Hosts", "such as api.stripe.com")
    };
    body = body.child(
        col().w_full().min_w(0.0).gap(6.0).child(forms::field_label(hosts)).child(
            input(&form.hosts, hosts, example, false, |st| &mut st.secrets.form.hosts, k)
                .key("secret-hosts"),
        ),
    );

    let mut uses = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(forms::field_label("The agent can use it"));
    for &used in uses_for(form.kind) {
        let (label, description) = use_text(used);
        let on = form.uses.contains(&used);
        uses = uses.child(
            forms::checkbox(
                on,
                label,
                Some(description.to_owned()),
                move |st: &mut AppState| st.secrets.form.toggle_use(used),
                k,
            )
            .key(format!("secret-use-{label}")),
        );
        if on && used == SecretUse::Proxy {
            uses = uses.child(injection(s, k, mobile));
        }
    }
    body = body.child(uses);

    if form.entered() {
        let labels = LIFETIMES.map(|days| days.to_string());
        body = body.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(forms::field_label("Days it lasts"))
                .child(
                    forms::segmented(
                        &labels,
                        None,
                        LIFETIMES.iter().position(|days| *days == form.lifetime_days),
                        "Days it lasts",
                        |st: &mut AppState, at, _| st.secrets.form.lifetime_days = LIFETIMES[at],
                        k,
                    )
                    .key("secret-lasts"),
                ),
        );
    }
    let mut hints = Vec::new();
    if form.uses.is_empty() {
        hints.push("Choose at least one use.");
    }
    if s.secrets.key_in_file() {
        hints.push("Stored encrypted with a key file on the agent’s machine, not a keyring.");
    }
    if !hints.is_empty() {
        body = body
            .child(text(hints.join(" ")).font(ty::caption()).color(c.text_muted).w_full().wrap());
    }
    if let Some(error) = &form.error {
        body = body.child(
            text(error.clone())
                .key("secret-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .w_full()
                .wrap(),
        );
    }

    let busy = s.secrets.busy();
    let footer = row()
        .gap(8.0)
        .center_y()
        .children(form.secret.is_some().then(|| {
            forms::ghost_button(
                if form.requested() {
                    "Decline"
                } else {
                    "Forget"
                },
                |st: &mut AppState| st.remove_secret(),
                k,
            )
            .key("secret-remove")
        }))
        .child(forms::compact_secondary_button(
            "Cancel",
            false,
            |st: &mut AppState| st.close_secret_form(),
            k,
        ))
        .child(
            forms::compact_primary_button(
                if busy { "Saving…" } else { "Save" },
                busy || !form.ready(),
                |st: &mut AppState| st.save_secret(),
                k,
            )
            .key("secret-save"),
        );
    let (title, purpose) = match &form.secret {
        Some(secret) => (secret.name.clone(), Some(secret.purpose.clone())),
        None => ("Add a secret".to_owned(), None),
    };
    components::modal_dialog(
        "secret-dialog",
        title,
        purpose.filter(|purpose| !purpose.is_empty()),
        true,
        if mobile { 356.0 } else { DIALOG_W },
        body,
        Some(footer),
        |st: &mut AppState| st.close_secret_form(),
        k,
        layer,
    );
}

/// Where the proxy puts the key: on one line, or two on a phone.
fn injection(s: &AppState, k: &Kit, mobile: bool) -> El {
    let form = &s.secrets.form;
    let place = forms::segmented(
        &["Header", "Query"],
        None,
        Some(usize::from(form.place == InjectionPlace::Query)),
        "Send the key in",
        |st: &mut AppState, at, _| {
            st.secrets.form.place = if at == 1 {
                InjectionPlace::Query
            } else {
                InjectionPlace::Header
            };
        },
        k,
    );
    let name = input(
        &form.header,
        "Header or parameter name",
        "Authorization",
        false,
        |st| &mut st.secrets.form.header,
        k,
    )
    .key("secret-header");
    let prefix = input(
        &form.prefix,
        "Value prefix",
        "Prefix",
        false,
        |st| &mut st.secrets.form.prefix,
        k,
    )
    .key("secret-prefix");
    let fields = row()
        .min_w(0.0)
        .gap(6.0)
        .child(col().grow(1.0).min_w(0.0).child(name))
        .child(col().w(80.0).child(prefix));
    let (line, fields) = if mobile {
        (col(), fields.w_full())
    } else {
        (row().center_y(), fields.grow(1.0))
    };
    line.key("secret-injection")
        .w_full()
        .min_w(0.0)
        .pl(28.0)
        .gap(6.0)
        .child(place)
        .child(fields)
}
