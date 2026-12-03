//! Black-box checks against a running `m08 serve`.
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

async fn http(addr: &str, req: String) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).to_string()
}

fn req(method: &str, path: &str, host: &str, extra: &[(&str, &str)], body: &str) -> String {
    let mut r = format!("{method} {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-length: {}\r\n", body.len());
    if !body.is_empty() {
        r.push_str("content-type: application/json\r\naccept: application/json\r\n");
    }
    for (k, v) in extra {
        r.push_str(&format!("{k}: {v}\r\n"));
    }
    r.push_str("\r\n");
    r.push_str(body);
    r
}

fn status(resp: &str) -> u16 {
    resp.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn set_cookies(resp: &str) -> Vec<String> {
    resp.lines().filter(|l| l.to_ascii_lowercase().starts_with("set-cookie:")).map(|l| l[11..].trim().to_string()).collect()
}

fn body(resp: &str) -> &str {
    resp.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")
}

pub async fn wsprobe() -> u8 {
    let mut ok = true;
    let mut check = |name: &str, pass: bool, detail: String| {
        println!("{} {name}: {detail}", if pass { "PASS" } else { "FAIL" });
        ok &= pass;
    };
    let a = "127.0.0.1:47180";
    let h = "127.0.0.1:47180";

    let r = http(a, req("GET", "/health", h, &[], "")).await;
    check("health", status(&r) == 200 && set_cookies(&r).is_empty(), format!("{} cookies={:?}", status(&r), set_cookies(&r)));
    let r = http(a, req("GET", "/health", "evil.example:47180", &[], "")).await;
    check("foreign Host refused", status(&r) == 403, format!("{}", status(&r)));
    let r = http(a, req("GET", "/api/session", h, &[("origin", "https://evil.example")], "")).await;
    check("foreign Origin refused", status(&r) == 403, format!("{}", status(&r)));
    let r = http(a, req("GET", "/api/session", h, &[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "cors")], "")).await;
    check("cross-site fetch refused", status(&r) == 403, format!("{}", status(&r)));
    let r = http(a, req("GET", "/api/session", h, &[], "")).await;
    check("session (signed out)", status(&r) == 200 && body(&r).contains("\"signed_in\":false"), format!("{} {}", status(&r), body(&r).trim()));
    let r = http(a, req("POST", "/api/echo", h, &[("origin", "http://127.0.0.1:47180")], "{}")).await;
    check("protected route without cookie", status(&r) == 401, format!("{}", status(&r)));
    let r = http(a, req("POST", "/api/login", h, &[("origin", "http://127.0.0.1:47180")], r#"{"password":"wrong"}"#)).await;
    check("wrong password", status(&r) == 401, format!("{}", status(&r)));
    let t = std::time::Instant::now();
    let r = http(a, req("POST", "/api/login", h, &[("origin", "http://127.0.0.1:47180")], r#"{"password":"correct horse"}"#)).await;
    let cookies = set_cookies(&r);
    check("login (scrypt N=2^15)", status(&r) == 200 && cookies.len() == 1 && cookies[0].starts_with("patterm_session="), format!("{} in {:?}, set-cookie={:?}", status(&r), t.elapsed(), cookies));
    let cookie = cookies.first().map(|c| c.split(';').next().unwrap().to_string()).unwrap_or_default();
    let r = http(a, req("POST", "/api/echo", h, &[("origin", "http://127.0.0.1:47180"), ("cookie", &cookie)], r#"{"s":"  padded  ","e":""}"#)).await;
    check("echo verbatim (no TrimStrings / empty->null)", status(&r) == 200 && body(&r).contains(r#""s":"  padded  ""#) && body(&r).contains(r#""e":"""#), format!("{} {}", status(&r), body(&r).trim()));
    check("no framework cookies anywhere", !r.to_ascii_lowercase().contains("laravel_session") && !r.contains("XSRF-TOKEN"), "checked echo response".into());
    let r = http("127.0.0.2:47181", req("GET", "/api/session", "127.0.0.2:47181", &[("cookie", &cookie)], "")).await;
    check("second listener 127.0.0.2:47181", status(&r) == 200 && body(&r).contains("\"signed_in\":true"), format!("{} {}", status(&r), body(&r).trim()));
    if let Ok(node_cookie) = std::env::var("M08_NODE_COOKIE") {
        let r = http(a, req("GET", "/api/session", h, &[("cookie", &format!("patterm_session={node_cookie}"))], "")).await;
        check("Node-minted cookie accepted", body(&r).contains("\"signed_in\":true"), body(&r).trim().to_string());
    }

    // WebSocket without Origin refused.
    let mut rq = "ws://127.0.0.1:47180/api/events".into_client_request().unwrap();
    rq.headers_mut().insert("cookie", cookie.parse().unwrap());
    let r = tokio_tungstenite::connect_async(rq.clone()).await;
    check("ws without Origin refused", r.is_err(), format!("{:?}", r.as_ref().err().map(|e| e.to_string())));
    rq.headers_mut().insert("origin", "http://127.0.0.1:47180".parse().unwrap());
    let mut no_cookie = rq.clone();
    no_cookie.headers_mut().remove("cookie");
    let r = tokio_tungstenite::connect_async(no_cookie).await;
    check("ws without cookie refused", r.is_err(), format!("{:?}", r.as_ref().err().map(|e| e.to_string())));

    // Fast consumer: binary frames arrive intact.
    let (mut ws, resp) = tokio_tungstenite::connect_async(rq.clone()).await.unwrap();
    let ws_cookies: Vec<_> = resp.headers().get_all("set-cookie").iter().collect();
    ws.send(Message::Text("flood 20".into())).await.unwrap();
    let mut frames = 0;
    let mut in_order = true;
    while let Some(Ok(m)) = ws.next().await {
        match m {
            Message::Binary(b) => {
                in_order &= b.len() == 65536 && u64::from_le_bytes(b[..8].try_into().unwrap()) == frames;
                frames += 1;
            }
            Message::Text(t) if t.as_str() == "done" => break,
            _ => {}
        }
    }
    check("ws binary frames", frames == 20 && in_order && ws_cookies.is_empty(), format!("{frames} x 64 KiB, in order={in_order}, set-cookie on upgrade={}", ws_cookies.len()));
    let _ = ws.close(None).await;

    // Slow consumer: stop reading; the server's 32-frame queue fills and it drops us.
    let (mut ws, _) = tokio_tungstenite::connect_async(rq.clone()).await.unwrap();
    ws.send(Message::Text("flood 5000".into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let mut got = 0u64;
    let mut ended = "stream ended";
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Binary(_)))) => got += 1,
            Ok(Some(Ok(Message::Text(t)))) if t.as_str() == "done" => { ended = "got done (NOT disconnected)"; break }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(_))) => { ended = "error/reset"; break }
            Ok(None) => break,
            Err(_) => { ended = "timeout"; break }
        }
    }
    check("slow consumer disconnected", got < 5000 && (ended == "stream ended" || ended == "error/reset"), format!("received {got}/5000 frames then {ended}"));

    let (mut ws, _) = tokio_tungstenite::connect_async(rq.clone()).await.unwrap();
    ws.send(Message::Text("db".into())).await.unwrap();
    if let Some(Ok(Message::Text(t))) = ws.next().await { println!("INFO db inside on_upgrade -> {t}"); }
    // Server still healthy afterwards.
    let r = http(a, req("GET", "/health", h, &[], "")).await;
    check("healthy after slow consumer", status(&r) == 200, format!("{}", status(&r)));
    println!("WSPROBE {}", if ok { "PASS" } else { "FAIL" });
    if ok { 0 } else { 1 }
}
