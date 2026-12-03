//! Drives `agy acp` (Antigravity's ACP server) the way AcpIntegratedHost.ts does,
//! with raw JSON-RPC framing plus typed parsing through agent-client-protocol-schema.
//! Usage: acp_driver [--only <step>[,<step>]]
use agent_client_protocol_schema::v1 as acp;
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use m0_4_harness_hosts::{s, Checklist, Proc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const MODEL: &str = "gemini-4-hydrogen";
const T: Duration = Duration::from_secs(180);

struct Acp {
    p: Proc,
    next_id: u64,
    session_id: String,
    /// Responses to our requests that arrived while waiting for something else.
    responses: HashMap<u64, Value>,
    typed_failures: BTreeMap<String, String>,
    updates: BTreeMap<String, usize>,
    tool_names: Vec<String>,
}

#[derive(Debug)]
enum In {
    Update(Value),
    Permission { rpc_id: Value, params: Value },
    Elicitation { rpc_id: Value, params: Value },
    Response { id: u64, frame: Value },
}

impl Acp {
    fn launch(cwd: &Path, captures: &Path, name: &str) -> Result<Self> {
        let p = Proc::spawn("agy", &["acp".to_string()], cwd, &[], &captures.join(format!("{name}.jsonl")))?;
        println!("spawned agy acp pid={:?}", p.pid());
        Ok(Self { p, next_id: 0, session_id: String::new(), responses: HashMap::new(), typed_failures: BTreeMap::new(), updates: BTreeMap::new(), tool_names: vec![] })
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let id = self.next_id;
        self.p.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.p.send(json!({"jsonrpc":"2.0","method":method,"params":params})).await
    }

    async fn respond(&mut self, id: &Value, result: Value) -> Result<()> {
        self.p.send(json!({"jsonrpc":"2.0","id":id,"result":result})).await
    }

    fn typed<T: serde::de::DeserializeOwned>(&mut self, label: &str, v: &Value) {
        if let Err(e) = serde_json::from_value::<T>(v.clone()) {
            self.typed_failures.entry(label.to_string()).or_insert_with(|| format!("{e}"));
        }
    }

    async fn next(&mut self, timeout: Duration) -> Result<In> {
        let f = self.p.next(timeout).await.ok_or_else(|| anyhow!("timed out"))?;
        let method = s(&f, &["method"]).to_string();
        if method.is_empty() {
            let id = f["id"].as_u64().unwrap_or(0);
            return Ok(In::Response { id, frame: f });
        }
        match method.as_str() {
            "session/update" => {
                let kind = s(&f, &["params", "update", "sessionUpdate"]).to_string();
                *self.updates.entry(kind.clone()).or_default() += 1;
                let params = f["params"].clone();
                self.typed::<acp::SessionNotification>(&format!("session/update {kind}"), &params);
                if kind == "tool_call" {
                    let n = f["params"]["update"]["title"].as_str().or(f["params"]["update"]["name"].as_str()).unwrap_or("?").to_string();
                    self.tool_names.push(n);
                }
                Ok(In::Update(f))
            }
            "session/request_permission" => {
                let params = f["params"].clone();
                self.typed::<acp::RequestPermissionRequest>("session/request_permission", &params);
                Ok(In::Permission { rpc_id: f["id"].clone(), params })
            }
            "elicitation/create" => Ok(In::Elicitation { rpc_id: f["id"].clone(), params: f["params"].clone() }),
            other => {
                // Same as the TS host: refuse client capabilities Patterm does not offer.
                if !f["id"].is_null() {
                    self.p.send(json!({"jsonrpc":"2.0","id":f["id"],"error":{"code":-32601,"message":"Client capability not supported by Patterm"}})).await?;
                }
                *self.updates.entry(format!("(method) {other}")).or_default() += 1;
                Ok(In::Update(f))
            }
        }
    }

    /// Wait for the response to request `id`, handing other traffic to `on`.
    async fn wait_response(&mut self, id: u64, mut on: impl FnMut(&In) -> Option<Value>) -> Result<Value> {
        if let Some(r) = self.responses.remove(&id) { return Ok(r); }
        loop {
            let ev = self.next(T).await?;
            if let In::Response { id: rid, frame } = &ev {
                if *rid == id { return Ok(frame.clone()); }
                self.responses.insert(*rid, frame.clone());
                continue;
            }
            if let Some(reply) = on(&ev) {
                match &ev {
                    In::Permission { rpc_id, .. } | In::Elicitation { rpc_id, .. } => { let r = rpc_id.clone(); self.respond(&r, reply).await?; }
                    _ => {}
                }
            }
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.request(method, params).await?;
        let r = self.wait_response(id, |_| None).await?;
        if !r["error"].is_null() { bail!("{method} failed: {}", r["error"]); }
        Ok(r["result"].clone())
    }

    async fn set_option(&mut self, config_id: &str, value: &str) -> Result<Value> {
        let sid = self.session_id.clone();
        self.call("session/set_config_option", json!({"sessionId":sid,"configId":config_id,"value":value})).await
    }

    async fn prompt(&mut self, text: &str) -> Result<u64> {
        let sid = self.session_id.clone();
        self.request("session/prompt", json!({"sessionId":sid,"prompt":[{"type":"text","text":text}]})).await
    }
}

fn option<'a>(params: &'a Value, kind: &str) -> Option<&'a str> {
    params["options"].as_array()?.iter().find(|o| o["kind"] == kind)?["optionId"].as_str()
}
fn select(id: &str) -> Value { json!({"outcome":{"outcome":"selected","optionId":id}}) }
fn allow_once(params: &Value) -> Value { option(params, "allow_once").map(select).unwrap_or(json!({"outcome":{"outcome":"cancelled"}})) }

fn text_of(ev: &In) -> Option<String> {
    if let In::Update(f) = ev {
        if s(f, &["params", "update", "sessionUpdate"]) == "agent_message_chunk" { return Some(s(f, &["params", "update", "content", "text"]).to_string()); }
    }
    None
}

fn brain(session: &str) -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap()).join(".gemini/antigravity-cli/brain").join(session).join(".system_generated")
}

// ---- inbox receipt (port of AntigravityPromptReceipt.inboxReceipt) ----

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*i)?;
        *i += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte < 0x80 { return Some(v); }
    }
    None
}

enum Field<'a> { Int(u64), Bytes(&'a [u8]) }

fn proto_fields(b: &[u8]) -> Option<HashMap<u64, Vec<Field<'_>>>> {
    let mut out: HashMap<u64, Vec<Field>> = HashMap::new();
    let mut i = 0;
    while i < b.len() {
        let key = varint(b, &mut i)?;
        if key < 8 { return None; }
        let (field, wire) = (key >> 3, key & 7);
        let value = match wire {
            0 => Field::Int(varint(b, &mut i)?),
            2 => { let len = varint(b, &mut i)? as usize; if i + len > b.len() { return None; } let v = &b[i..i + len]; i += len; Field::Bytes(v) }
            1 => { i += 8; if i > b.len() { return None; } continue; }
            5 => { i += 4; if i > b.len() { return None; } continue; }
            _ => return None,
        };
        out.entry(field).or_default().push(value);
    }
    Some(out)
}

/// Field 1 = 14 (user input), field 4 = 3 (explicit), field 19 -> field 2 = text.
fn inbox_text(payload_b64: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(payload_b64).ok()?;
    let step = proto_fields(&bytes)?;
    if !matches!(step.get(&1)?.first()?, Field::Int(14)) || !matches!(step.get(&4)?.first()?, Field::Int(3)) { return None; }
    let Field::Bytes(input) = step.get(&19)?.first()? else { return None };
    let inner = proto_fields(input)?;
    let Field::Bytes(text) = inner.get(&2)?.first()? else { return None };
    String::from_utf8(text.to_vec()).ok()
}

fn inbox_names(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir).map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
}

/// None until a new user record appears; then whether its text matches.
fn inbox_receipt(dir: &Path, seen: &HashSet<String>, session: &str, text: &str) -> Option<(bool, String)> {
    let mut recs: Vec<(String, Value)> = vec![];
    for name in inbox_names(dir) {
        if seen.contains(&name) || !name.ends_with(".json") { continue; }
        let Ok(raw) = std::fs::read_to_string(dir.join(&name)) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
        if v["sender"] != "user" || v["recipient"] != session { continue; }
        recs.push((s(&v, &["timestamp"]).to_string(), v));
    }
    recs.sort_by(|a, b| a.0.cmp(&b.0));
    let (_, first) = recs.first()?;
    let got = inbox_text(s(first, &["stepPayload"])).unwrap_or_default();
    Some((got == text, got))
}

#[tokio::main]
async fn main() -> Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let captures = root.join("captures");
    let args: Vec<String> = std::env::args().collect();
    let only: Option<Vec<String>> = args.iter().position(|a| a == "--only").map(|i| args[i + 1].split(',').map(String::from).collect());
    let want = |step: &str| only.as_ref().map_or(true, |o| o.iter().any(|x| x == step));
    let mut list = Checklist::default();
    let cwd = std::env::temp_dir().join("m04-agy-scratch");
    std::fs::create_dir_all(&cwd)?;
    let cwd_s = cwd.display().to_string();

    let mut a = Acp::launch(&cwd, &captures, "agy-main")?;
    // 1. initialize
    let init = a.call("initialize", json!({"protocolVersion":1,"clientCapabilities":{"elicitation":{"form":{},"url":{}}},"clientInfo":{"name":"Patterm","version":"0.6.0"}})).await?;
    a.typed::<acp::InitializeResponse>("initialize result", &init);
    let caps = &init["agentCapabilities"];
    list.add("initialize", init["protocolVersion"] == 1, format!("loadSession={} close={} systemPrompt.append={} agent={}", caps["loadSession"], !caps["sessionCapabilities"]["close"].is_null(), caps["_meta"]["antigravity"]["systemPrompt"]["append"], init["agentInfo"]["version"]));

    // 2. session/new with Patterm's context through the Antigravity _meta extension.
    let new = a.call("session/new", json!({"cwd":cwd_s,"mcpServers":[],"_meta":{"antigravity":{"systemPrompt":{"append":"You are in a protocol test. Keep every reply to one short line."}}}})).await?;
    a.typed::<acp::NewSessionResponse>("session/new result", &new);
    a.session_id = s(&new, &["sessionId"]).to_string();
    let sid = a.session_id.clone();
    list.add("session/new", !sid.is_empty(), format!("sessionId={sid} configOptions={:?}", new["configOptions"].as_array().map(|o| o.iter().map(|x| s(x, &["id"]).to_string()).collect::<Vec<_>>())));
    for (k, v) in [("model", MODEL), ("thought_level", "low"), ("mode", "default")] {
        let r = a.set_option(k, v).await?;
        let cur = r["configOptions"].as_array().and_then(|o| o.iter().find(|x| x["id"] == k)).map(|x| x["currentValue"].clone());
        list.add(&format!("set_config_option {k}"), cur == Some(json!(v)), format!("currentValue={cur:?}"));
    }

    // 3. Codeword for the load check.
    let id = a.prompt("Remember the codeword MANGO. Reply with just OK.").await?;
    let mut reply = String::new();
    let r = a.wait_response(id, |ev| { if let Some(t) = text_of(ev) { reply.push_str(&t); } None }).await?;
    list.add("session/prompt", s(&r, &["result", "stopReason"]) == "end_turn", format!("stopReason={} reply={reply:?} usage={}", r["result"]["stopReason"], r["result"]["usage"]));

    // 4. Permission prompts: allow once, then reject once.
    if want("perm") {
        let id = a.prompt("Use your terminal tool to run exactly `touch alpha.txt`. After it finishes, use the terminal tool to run exactly `touch beta.txt`. Then reply done.").await?;
        let mut n = 0;
        let mut seen: Vec<String> = vec![];
        let r = a.wait_response(id, |ev| {
            if let In::Permission { params, .. } = ev {
                n += 1;
                let kinds: Vec<String> = params["options"].as_array().map(|o| o.iter().map(|x| s(x, &["kind"]).to_string()).collect()).unwrap_or_default();
                seen.push(format!("#{n} title={:?} kind={} options={kinds:?} rawInput={}", s(params, &["toolCall", "title"]), params["toolCall"]["kind"], params["toolCall"]["rawInput"]));
                return Some(if n == 1 { allow_once(params) } else { option(params, "reject_once").map(select).unwrap_or(json!({"outcome":{"outcome":"cancelled"}})) });
            }
            None
        }).await?;
        for line in &seen { println!("  permission {line}"); }
        list.add("request_permission allow then reject", n >= 2 && cwd.join("alpha.txt").exists() && !cwd.join("beta.txt").exists(),
            format!("prompts={n} alpha.txt={} beta.txt={} stopReason={}", cwd.join("alpha.txt").exists(), cwd.join("beta.txt").exists(), r["result"]["stopReason"]));
    }

    // 5. Elicitation through agy's ask_question tool, if it uses elicitation/create.
    if want("elicit") {
        let id = a.prompt("Use your ask_question tool to ask me one question: which colour do I prefer, red or blue? Then reply with my answer.").await?;
        let mut form = String::new();
        let mut perms = 0;
        let mut reply = String::new();
        let r = a.wait_response(id, |ev| {
            if let Some(t) = text_of(ev) { reply.push_str(&t); }
            match ev {
                In::Elicitation { params, .. } => {
                    form = params.to_string();
                    // Answer the first property of the schema with "blue".
                    let key = params["requestedSchema"]["properties"].as_object().and_then(|o| o.keys().next().cloned()).unwrap_or("answer".into());
                    let prop = &params["requestedSchema"]["properties"][&key];
                    let value = if prop["type"] == "array" { json!(["blue"]) } else { json!("blue") };
                    let value = if let Some(e) = prop["enum"].as_array().or(prop["items"]["enum"].as_array()) {
                        let pick = e.iter().find(|x| x.as_str().map_or(false, |s| s.to_lowercase().contains("blue"))).cloned().unwrap_or(e[0].clone());
                        if prop["type"] == "array" { json!([pick]) } else { pick }
                    } else if let Some(one) = prop["oneOf"].as_array().or(prop["items"]["anyOf"].as_array()).or(prop["items"]["oneOf"].as_array()) {
                        let pick = one.iter().find(|x| x.to_string().to_lowercase().contains("blue")).map(|x| x["const"].clone()).unwrap_or(one[0]["const"].clone());
                        if prop["type"] == "array" { json!([pick]) } else { pick }
                    } else { value };
                    Some(json!({"action":"accept","content":{ key: value }}))
                }
                In::Permission { params, .. } => { perms += 1; Some(allow_once(params)) }
                _ => None,
            }
        }).await?;
        list.add("elicitation/create (ask_question)", !form.is_empty() && reply.to_lowercase().contains("blue"), format!("form={form} permissions={perms} reply={reply:?} stopReason={}", r["result"]["stopReason"]));
    }

    // 6. Steer while a turn runs, confirmed from the session inbox.
    if want("steer") {
        let inbox = brain(&sid).join("messages");
        let id1 = a.prompt("Use your terminal tool to run exactly `sleep 20 && touch slept.txt`, wait for it to finish, then reply finished.").await?;
        // Wait until the tool runs (approve it), then steer.
        loop {
            match a.next(T).await? {
                In::Permission { rpc_id, params } => { a.respond(&rpc_id, allow_once(&params)).await?; }
                In::Update(f) if s(&f, &["params", "update", "status"]) == "in_progress" => break,
                In::Response { id, frame } => { a.responses.insert(id, frame); }
                _ => {}
            }
        }
        let steer = "Also include the word BANANA in your final reply.";
        let seen = inbox_names(&inbox);
        let sent_at = Instant::now();
        let sent_wall = SystemTime::now();
        let id2 = a.prompt(steer).await?;
        let mut receipt: Option<(bool, String, u128)> = None;
        let mut first_done: Option<Value> = None;
        let mut reply = String::new();
        let deadline = Instant::now() + T;
        while Instant::now() < deadline {
            if receipt.is_none() {
                if let Some((ok, got)) = inbox_receipt(&inbox, &seen, &sid, steer) { receipt = Some((ok, got, sent_at.elapsed().as_millis())); }
            }
            match a.next(Duration::from_millis(50)).await {
                Ok(In::Response { id, frame }) if id == id1 => { println!("  first prompt ended: {}", frame["result"]); first_done = Some(frame); }
                Ok(In::Response { id, frame }) if id == id2 => {
                    let first = first_done.clone().or_else(|| a.responses.remove(&id1));
                    list.add("steer inbox receipt", receipt.as_ref().map_or(false, |r| r.0), format!("{:?} (ms after dispatch)", receipt));
                    list.add("steer: joined prompt ends first", first.is_some(), format!("first={:?} second={}", first.map(|f| f["result"].clone()), frame["result"]));
                    list.add("steer: reply honours it", reply.contains("BANANA"), format!("reply={reply:?}"));
                    break;
                }
                Ok(In::Response { id, frame }) => { a.responses.insert(id, frame); }
                Ok(In::Permission { rpc_id, params }) => a.respond(&rpc_id, allow_once(&params)).await?,
                Ok(ev) => { if let Some(t) = text_of(&ev) { reply.push_str(&t); } }
                Err(_) => {}
            }
        }
        let _ = sent_wall;
    }

    // 7. Cancel a running turn.
    if want("cancel") {
        let id = a.prompt("Write the numbers from one to three hundred in words, one per line.").await?;
        loop {
            let ev = a.next(T).await?;
            if text_of(&ev).is_some() { break; }
            if let In::Response { id, frame } = ev { a.responses.insert(id, frame); }
        }
        let t0 = Instant::now();
        a.notify("session/cancel", json!({"sessionId":sid})).await?;
        let r = a.wait_response(id, |_| None).await?;
        list.add("session/cancel", s(&r, &["result", "stopReason"]) == "cancelled", format!("stopReason={} after {} ms", r["result"]["stopReason"], t0.elapsed().as_millis()));
    }

    // 8. Subagent.
    if want("subagent") {
        let before = a.tool_names.len();
        let id = a.prompt("Use your invoke_subagent tool to start one subagent whose only task is to reply with the word KIWI. Wait for its answer, then tell me what it said.").await?;
        let mut reply = String::new();
        let mut perms = 0;
        let r = a.wait_response(id, |ev| {
            if let Some(t) = text_of(ev) { reply.push_str(&t); }
            if let In::Permission { params, .. } = ev { perms += 1; return Some(allow_once(params)); }
            None
        }).await?;
        let tools = a.tool_names[before..].to_vec();
        // Pair with disk, as AntigravitySubagents does: parent transcript, then subagents/.
        let transcript = std::fs::read_to_string(brain(&sid).join("logs/transcript.jsonl")).unwrap_or_default();
        let invoke_rows = transcript.lines().filter(|l| l.contains("invoke_subagent")).count();
        let sub_dir = brain(&sid).join("subagents");
        let subs: Vec<String> = inbox_names(&sub_dir).into_iter().collect();
        let child_transcripts: Vec<String> = subs.iter().filter_map(|f| std::fs::read_to_string(sub_dir.join(f)).ok())
            .filter_map(|t| serde_json::from_str::<Value>(&t).ok()).map(|v| v.to_string().chars().take(200).collect()).collect();
        list.add("subagent observed", invoke_rows > 0 || !subs.is_empty(), format!("tools={tools:?} perms={perms} transcript invoke rows={invoke_rows} subagents/={subs:?} meta={child_transcripts:?} reply={reply:?} stopReason={}", r["result"]["stopReason"]));
    }

    // 9. Close, then session/load in a new process.
    let closed = a.call("session/close", json!({"sessionId":sid})).await;
    list.add("session/close", closed.is_ok(), format!("{closed:?}"));
    let updates_first = a.updates.clone();
    let mut typed_failures = a.typed_failures.clone();
    let code = a.p.close_stdin_and_wait(Duration::from_secs(20)).await;
    list.add("clean exit on stdin close", matches!(code, Ok(Some(0))), format!("{code:?}"));

    let mut b = Acp::launch(&cwd, &captures, "agy-load")?;
    b.call("initialize", json!({"protocolVersion":1,"clientCapabilities":{"elicitation":{"form":{},"url":{}}},"clientInfo":{"name":"Patterm","version":"0.6.0"}})).await?;
    b.session_id = sid.clone();
    let id = b.request("session/load", json!({"sessionId":sid,"cwd":cwd_s,"mcpServers":[],"_meta":{"antigravity":{"systemPrompt":{"append":"You are in a protocol test. Keep every reply to one short line."}}}})).await?;
    let mut replayed = 0;
    let load = b.wait_response(id, |ev| { if matches!(ev, In::Update(_)) { replayed += 1; } None }).await?;
    list.add("session/load", load["error"].is_null(), format!("replayed updates={replayed} result keys={:?}", load["result"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>())));
    b.set_option("model", MODEL).await.ok();
    let id = b.prompt("What codeword did I ask you to remember? Reply with the codeword only.").await?;
    let mut reply = String::new();
    b.wait_response(id, |ev| { if let Some(t) = text_of(ev) { reply.push_str(&t); } None }).await?;
    list.add("loaded session remembers", reply.contains("MANGO"), format!("reply={reply:?}"));
    let updates_load = b.updates.clone();
    typed_failures.extend(b.typed_failures.clone());
    b.call("session/close", json!({"sessionId":sid})).await.ok();
    b.p.close_stdin_and_wait(Duration::from_secs(20)).await.ok();

    println!("\n==== session/update kinds (first process) ====");
    for (k, v) in &updates_first { println!("{v:5}  {k}"); }
    println!("\n==== session/update kinds (loaded process) ====");
    for (k, v) in &updates_load { println!("{v:5}  {k}"); }
    println!("\n==== typed parse failures (agent-client-protocol-schema) ====");
    for (k, v) in &typed_failures { println!("{k}: {v}"); }
    list.add("typed schema parses every frame", typed_failures.is_empty(), format!("{} kinds failed", typed_failures.len()));
    list.print();
    Ok(())
}
