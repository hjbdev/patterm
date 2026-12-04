//! Snoozes, as the TypeScript schema has them (migrations 053 and 054), so
//! the importer copies them unchanged. An agent snoozes until its next
//! message, keeping an optional reminder after it wakes; a project snoozes
//! until a time, holding its notifications meanwhile.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "alter table processes add column snoozed_at text",
        "alter table processes add column snooze_reminder text",
        "alter table projects add column snoozed_until text",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
