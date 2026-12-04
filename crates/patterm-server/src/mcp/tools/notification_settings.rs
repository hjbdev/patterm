//! The owner's notification settings and the test notice, for Settings and
//! a paired host's Settings: hidden `settings_notifications_get`,
//! `settings_notifications_update` and `notifications_test`.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::notifications::{NotificationSettings, NotificationTested};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::agent_messages::AgentMessages;
use crate::mcp::{Call, Registry, refused};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "settings_notifications_get",
            "settings",
            "Read notification settings for this host.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, _args: NoArgs| {
            crate::settings::read::<NotificationSettings>().await
        });

    registry
        .tool(
            "settings_notifications_update",
            "settings",
            "Update notification settings for this host.",
        )
        .hidden()
        .changes(&[ChangeTopic::Settings])
        .handle(async |_call: Call, args: Document| {
            let settings: NotificationSettings = serde_json::from_value(Value::Object(args.0))
                .map_err(|error| refused(format!("Invalid notification settings: {error}")))?;
            crate::notifications::update_settings(settings).await
        });

    registry
        .tool(
            "notifications_test",
            "settings",
            "Send a test notification from this host.",
        )
        .hidden()
        // The notice announces itself.
        .changes(&[])
        .handle(
            async |_call: Call, _args: NoArgs| -> laravel::Result<NotificationTested> {
                let messages = laravel::resolve::<AgentMessages>().await?;
                Ok(NotificationTested {
                    raised: crate::notifications::test(&messages).await?,
                })
            },
        );
}

/// The TypeScript schemas were `{type: "object"}`.
#[derive(Deserialize, JsonSchema)]
struct NoArgs {}

/// The whole settings object, checked as the HTTP route checks it.
#[derive(Deserialize, JsonSchema)]
struct Document(Map<String, Value>);
