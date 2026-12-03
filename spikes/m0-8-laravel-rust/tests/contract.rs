//! A few contract-style round trips on Laravel's parallel test harness (spike M0.8 only).
use laravel::testing::prelude::*;

const HOST: &str = "127.0.0.1:47180";

#[laravel::test]
async fn health_round_trip(app: Application) {
    app.get("/health").header("host", HOST).await.assert_ok().assert_json(json!({ "ok": true }));
}

#[laravel::test]
async fn foreign_host_is_refused(app: Application) {
    app.get("/health").header("host", "evil.example").await.assert_status(403);
}

#[laravel::test]
async fn protected_routes_need_the_patterm_cookie(app: Application) {
    app.post("/api/echo").header("host", HOST).json(json!({ "a": 1 })).await.assert_status(401);
}

#[laravel::test]
async fn sign_in_then_echo_verbatim(app: Application) {
    let response = app
        .post("/api/login")
        .header("host", HOST)
        .json(json!({ "password": "correct horse" }))
        .await;
    response.assert_ok();
    let set_cookie = response.headers().get("set-cookie").expect("cookie").to_str().unwrap().to_owned();
    assert!(set_cookie.starts_with("patterm_session="));
    let cookie = set_cookie.split(';').next().unwrap().to_owned();
    app.post("/api/echo")
        .header("host", HOST)
        .header("cookie", &cookie)
        .json(json!({ "s": "  padded  ", "e": "" }))
        .await
        .assert_ok()
        .assert_json(json!({ "s": "  padded  ", "e": "" }));
}
