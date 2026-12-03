#![expect(
    clippy::unwrap_used,
    reason = "a fixture that fails to decode fails its test"
)]

use super::*;

#[test]
fn busy_turns_are_read_from_the_message() {
    let message = "failed to submit turn input: ActiveTurnNotSteerable { turn_kind: Compact }";
    assert_eq!(not_steerable(message).as_deref(), Some("compact"));
    assert_eq!(
        not_steerable("ActiveTurnNotSteerable{turn_kind:Review}").as_deref(),
        Some("review")
    );
    assert_eq!(not_steerable("no active turn to interrupt"), None);
}

#[test]
fn cursors_round_trip_as_codex_sent_them() {
    let string = json!({ "data": [{}], "nextCursor": "{\"offset\":50}" });
    assert_eq!(next_cursor(&string).as_deref(), Some("{\"offset\":50}"));
    assert_eq!(parse_cursor("{\"offset\":50}"), json!("{\"offset\":50}"));

    let object = json!({ "data": [{}], "nextCursor": { "offset": 50 } });
    let cursor = next_cursor(&object).unwrap();
    assert_eq!(parse_cursor(&cursor), json!({ "offset": 50 }));

    // An empty page marks the start of the thread, whatever the cursor.
    assert_eq!(next_cursor(&json!({ "data": [], "nextCursor": "x" })), None);
    assert_eq!(
        next_cursor(&json!({ "data": [{}], "nextCursor": "" })),
        None
    );
}

#[test]
fn goals_need_an_objective() {
    let goal = threads::goal(&json!({
        "objective": "ship it", "status": "budgetLimited", "tokensUsed": 10, "updatedAt": 2,
    }))
    .unwrap();
    assert_eq!(goal.status, GoalStatus::BudgetLimited);
    assert_eq!(goal.tokens_used, Some(10));
    assert_eq!(
        goal.updated_at,
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(2))
    );
    assert_eq!(
        threads::goal(&json!({ "objective": "", "status": "active" })),
        None
    );
    assert_eq!(threads::goal(&Value::Null), None);
}
