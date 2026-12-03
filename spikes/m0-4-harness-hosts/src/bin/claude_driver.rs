//! Drives `claude -p` in stream-json mode the way ClaudeIntegratedHost.ts does.
//! Usage: claude_driver [--only <step>[,<step>]] [--fixtures]
use anyhow::{bail, Result};
use m0_4_harness_hosts::{s, Checklist, Proc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MODEL: &str = "haiku";
const T: Duration = Duration::from_secs(120);

struct Claude {
    p: Proc,
    session_id: String,
}

/// What the host's receive loop hands back to the scenario.
#[derive(Debug)]
enum Event {
    Frame(Value),
    /// can_use_tool (permission, AskUserQuestion, ExitPlanMode) or elicitation.
    Prompt { request_id: String, request: Value },
}

/// The TS `receiveControlRequest` policy as a pure function: which control
/// requests become a person's prompt, and the automatic reply for the rest.
pub fn classify_control_request(frame: &Value) -> (String, Option<Value>) {
    let request_id = match &frame["request_id"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let req = &frame["request"];
    let subtype = s(req, &["subtype"]);
    let kind = match subtype {
        "can_use_tool" if s(req, &["tool_name"]) == "AskUserQuestion" && req["input"]["questions"].is_array() => "question",
        "can_use_tool" if s(req, &["tool_name"]) == "ExitPlanMode" => "plan",
        "can_use_tool" => "permission",
        "elicitation" => "form",
        "request_user_dialog" => {
            return ("auto:dialog-cancelled".into(), Some(json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,"response":{"behavior":"cancelled"}}})));
        }
        other => {
            return (format!("auto:error({other})"), Some(json!({"type":"control_response","response":{"subtype":"error","request_id":request_id,"error":format!("Patterm does not handle {}", if other.is_empty() {"this request"} else {other})}})));
        }
    };
    (kind.into(), None)
}

impl Claude {
    fn launch(cwd: &Path, captures: &Path, name: &str, session_id: &str, resume: bool, mode: &str, mcp_config: &Path) -> Result<Self> {
        let mut args: Vec<String> = [
            "-p", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json", "--include-partial-messages",
            "--replay-user-messages", "--permission-prompts", "host", "--mcp-config",
        ].iter().map(|x| x.to_string()).collect();
        args.push(mcp_config.display().to_string());
        // Spike-only: keep the user's own MCP servers out of the run. Patterm omits this.
        args.push("--strict-mcp-config".into());
        args.extend(["--permission-prompt-tool", "stdio", "--append-system-prompt",
            "You are running inside a protocol test. Keep replies to one short line.",
            "--permission-mode", mode, "--model", MODEL].iter().map(|x| x.to_string()));
        if resume { args.extend(["--resume".into(), session_id.into()]); } else { args.extend(["--session-id".into(), session_id.into()]); }
        let env = [
            ("CLAUDE_CODE_ARTIFACT", "1"),
            ("CLAUDE_CODE_ARTIFACT_AUTO_OPEN", "0"),
            ("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1"),
        ];
        let p = Proc::spawn("claude", &args, cwd, &env, &captures.join(format!("{name}.jsonl")))?;
        println!("spawned claude pid={:?} session={session_id} resume={resume}", p.pid());
        Ok(Self { p, session_id: session_id.into() })
    }

    async fn control(&mut self, request_id: &str, request: Value) -> Result<()> {
        self.p.send(json!({"type":"control_request","request_id":request_id,"request":request})).await
    }

    async fn prompt(&mut self, uuid: &str, text: &str) -> Result<()> {
        self.p.send(json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":text}]},"parent_tool_use_id":null,"session_id":self.session_id,"uuid":uuid})).await
    }

    async fn reply(&mut self, request_id: &str, response: Value) -> Result<()> {
        self.p.send(json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,"response":response}})).await
    }

    /// One step of the host's receive loop: count, auto-answer, classify.
    async fn next(&mut self, timeout: Duration) -> Option<Event> {
        let f = self.p.next(timeout).await?;
        let ty = s(&f, &["type"]).to_string();
        let key = match ty.as_str() {
            "system" => format!("system/{}", s(&f, &["subtype"])),
            "stream_event" => format!("stream_event/{}", s(&f, &["event", "type"])),
            "control_request" => format!("control_request/{}", s(&f, &["request", "subtype"])),
            "control_response" => format!("control_response/{}", s(&f, &["response", "subtype"])),
            "result" => format!("result/{}", s(&f, &["subtype"])),
            "command_lifecycle" => format!("command_lifecycle/{}", s(&f, &["state"])),
            "user" if f["isReplay"] == json!(true) => "user(replay)".into(),
            _ => ty.clone(),
        };
        self.p.bump(key);
        if ty == "control_request" {
            let (kind, auto) = classify_control_request(&f);
            if let Some(reply) = auto {
                println!("  auto-answered control_request {kind}");
                let _ = self.p.send(reply).await;
                return Some(Event::Frame(f));
            }
            return Some(Event::Prompt { request_id: kind_id(&f), request: f["request"].clone() });
        }
        Some(Event::Frame(f))
    }

    /// Pump until `pred` matches a frame; prompts are returned to the caller.
    async fn until(&mut self, what: &str, mut pred: impl FnMut(&Value) -> bool) -> Result<Event> {
        loop {
            match self.next(T).await {
                None => bail!("timed out waiting for {what}"),
                Some(Event::Frame(f)) if pred(&f) => return Ok(Event::Frame(f)),
                Some(e @ Event::Prompt { .. }) => return Ok(e),
                Some(_) => {}
            }
        }
    }

    async fn until_frame(&mut self, what: &str, pred: impl FnMut(&Value) -> bool) -> Result<Value> {
        match self.until(what, pred).await? {
            Event::Frame(f) => Ok(f),
            Event::Prompt { request, .. } => bail!("unexpected prompt while waiting for {what}: {request}"),
        }
    }

    async fn until_prompt(&mut self, what: &str) -> Result<(String, Value)> {
        match self.until(what, |_| false).await? {
            Event::Prompt { request_id, request } => Ok((request_id, request)),
            Event::Frame(_) => unreachable!(),
        }
    }

    async fn control_ok(&mut self, id: &str, request: Value) -> Result<Value> {
        self.control(id, request).await?;
        let id = id.to_string();
        self.until_frame(&format!("control_response {id}"), |f| s(f, &["type"]) == "control_response" && s(f, &["response", "request_id"]) == id).await
    }

    async fn until_result(&mut self) -> Result<Value> {
        self.until_frame("result", |f| s(f, &["type"]) == "result").await
    }
}

fn kind_id(f: &Value) -> String {
    match &f["request_id"] { Value::String(s) => s.clone(), v => v.to_string() }
}

fn uuid() -> String { uuid::Uuid::new_v4().to_string() }

fn tool_result_text(f: &Value) -> String {
    f["message"]["content"].as_array().map(|a| a.iter().filter(|b| b["type"] == "tool_result").map(|b| match &b["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(""),
        _ => String::new(),
    }).collect::<Vec<_>>().join("|")).unwrap_or_default()
}

/// Parsing check for control requests we cannot trigger cheaply: captured or
/// documented frames go through the same classifier and reply builder.
fn fixtures(dir: &Path, list: &mut Checklist) -> Result<()> {
    let text = std::fs::read_to_string(dir.join("claude_control_requests.jsonl"))?;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let f: Value = serde_json::from_str(line)?;
        let (kind, auto) = classify_control_request(&f);
        let expected = f["_expect"].as_str().unwrap_or("");
        let ok = kind == expected;
        list.add(&format!("fixture {}", s(&f, &["request", "subtype"])), ok, format!("classified {kind}; reply {}", auto.map(|v| v.to_string()).unwrap_or_else(|| "(prompt shown to a person)".into())));
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let captures = root.join("captures");
    let args: Vec<String> = std::env::args().collect();
    let mut list = Checklist::default();
    fixtures(&root.join("fixtures"), &mut list)?;
    if args.iter().any(|a| a == "--fixtures") { list.print(); return Ok(()); }
    let only: Option<Vec<String>> = args.iter().position(|a| a == "--only").map(|i| args[i + 1].split(',').map(String::from).collect());
    let want = |step: &str| only.as_ref().map_or(true, |o| o.iter().any(|x| x == step));

    let cwd = std::env::temp_dir().join("m04-claude-scratch");
    std::fs::create_dir_all(&cwd)?;
    let empty_mcp = root.join("fixtures/empty-mcp.json");
    std::fs::write(&empty_mcp, r#"{"mcpServers":{}}"#)?;
    let elicit_mcp = root.join("fixtures/elicit-mcp.json");
    std::fs::write(&elicit_mcp, serde_json::to_string(&json!({"mcpServers":{"spike":{"command":"python3","args":[root.join("elicit_mcp.py")]}}}))?)?;

    let sid = uuid();
    let mut c = Claude::launch(&cwd, &captures, "claude-main", &sid, false, "default", &elicit_mcp)?;

    // A. initialize and get_settings, as the host does on every start.
    let init = c.control_ok("patterm_initialize", json!({"subtype":"initialize"})).await?;
    let r = &init["response"]["response"];
    list.add("initialize", s(&init, &["response", "subtype"]) == "success",
        format!("models={} commands={} current_permission_mode={}", r["models"].as_array().map_or(0, |a| a.len()), r["commands"].as_array().map_or(0, |a| a.len()), r["current_permission_mode"]));
    let settings = c.control_ok("patterm_settings", json!({"subtype":"get_settings"})).await?;
    list.add("get_settings", s(&settings, &["response", "subtype"]) == "success", format!("applied={}", settings["response"]["response"]["applied"]));

    // B. Codeword for the resume check, and the replay/lifecycle acknowledgements.
    let u0 = uuid();
    c.prompt(&u0, "Remember the codeword PAPAYA. Reply with just OK.").await?;
    let replay = c.until_frame("replay", |f| s(f, &["type"]) == "user" && s(f, &["uuid"]) == u0).await?;
    list.add("replay-user-messages ack", replay["isReplay"] == json!(true), format!("isReplay={}", replay["isReplay"]));
    let res = c.until_result().await?;
    list.add("turn result", res["is_error"] == json!(false), format!("subtype={} result={:?} user_message_uuid={}", s(&res, &["subtype"]), s(&res, &["result"]), res["user_message_uuid"]));

    let title = c.control_ok(&format!("patterm_title_{}", uuid()), json!({"subtype":"generate_session_title","description":"Remember a codeword","persist":true})).await?;
    list.add("generate_session_title", s(&title, &["response", "subtype"]) == "success", format!("title={}", title["response"]["response"]["title"]));

    // C. Permission prompts: allow once, then deny once.
    if want("perm") {
        let u1 = uuid();
        c.prompt(&u1, "Use the Bash tool to run exactly `touch alpha.txt && echo alpha`. When it finishes, use the Bash tool to run exactly `touch beta.txt && echo beta`. Then reply done.").await?;
        let (id1, req1) = c.until_prompt("first can_use_tool").await?;
        list.add("can_use_tool #1", s(&req1, &["tool_name"]) == "Bash", format!("tool={} input={} suggestions={} title={:?}", s(&req1, &["tool_name"]), req1["input"], req1["permission_suggestions"].as_array().map_or(0, |a| a.len()), req1["title"]));
        c.reply(&id1, json!({"behavior":"allow","updatedInput":req1["input"]})).await?;
        let tr = c.until_frame("tool_result alpha", |f| s(f, &["type"]) == "user" && tool_result_text(f).contains("alpha")).await?;
        list.add("allow once -> tool ran", true, tool_result_text(&tr));
        let (id2, req2) = c.until_prompt("second can_use_tool").await?;
        c.reply(&id2, json!({"behavior":"deny","message":"Rejected by user","interrupt":false})).await?;
        let tr2 = c.until_frame("denied tool_result", |f| s(f, &["type"]) == "user" && f["message"]["content"].as_array().map_or(false, |a| a.iter().any(|b| b["type"] == "tool_result"))).await?;
        list.add("deny once -> error tool_result", tr2["message"]["content"][0]["is_error"] == json!(true), format!("tool={} result={}", s(&req2, &["tool_name"]), tool_result_text(&tr2)));
        let res = c.until_result().await?;
        list.add("perm turn result", true, format!("subtype={} result={:?}", s(&res, &["subtype"]), s(&res, &["result"])));
    }

    // D. Settings control requests.
    if want("settings") {
        let r = c.control_ok(&uuid(), json!({"subtype":"set_model","model":MODEL})).await?;
        list.add("set_model", s(&r, &["response", "subtype"]) == "success", r["response"].to_string());
        let r = c.control_ok(&uuid(), json!({"subtype":"apply_flag_settings","settings":{"effortLevel":"low"}})).await?;
        list.add("apply_flag_settings effortLevel", s(&r, &["response", "subtype"]) == "success", r["response"].to_string());
        let st = c.control_ok("patterm_settings", json!({"subtype":"get_settings"})).await?;
        list.add("get_settings after effort", true, format!("applied={}", st["response"]["response"]["applied"]));
        let r = c.control_ok(&uuid(), json!({"subtype":"set_permission_mode","mode":"plan"})).await?;
        list.add("set_permission_mode plan", s(&r, &["response", "subtype"]) == "success", r["response"].to_string());
    }

    // E. ExitPlanMode prompt answered "keep planning".
    if want("plan") {
        if !want("settings") { c.control_ok(&uuid(), json!({"subtype":"set_permission_mode","mode":"plan"})).await?; }
        c.prompt(&uuid(), "Plan creating a file named plan.txt containing hi. Do not explore; present a one-line plan with ExitPlanMode right away.").await?;
        let (id, req) = c.until_prompt("ExitPlanMode").await?;
        list.add("can_use_tool ExitPlanMode", s(&req, &["tool_name"]) == "ExitPlanMode", format!("plan={:?}", s(&req, &["input", "plan"])));
        c.reply(&id, json!({"behavior":"deny","message":"Keep planning","interrupt":false})).await?;
        // The model may call ExitPlanMode again after feedback; deny until the turn ends.
        loop {
            match c.until("plan result", |f| s(f, &["type"]) == "result").await? {
                Event::Frame(f) => { list.add("plan turn result", true, format!("subtype={}", s(&f, &["subtype"]))); break; }
                Event::Prompt { request_id, .. } => c.reply(&request_id, json!({"behavior":"deny","message":"Keep planning","interrupt":false})).await?,
            }
        }
        let r = c.control_ok(&uuid(), json!({"subtype":"set_permission_mode","mode":"default"})).await?;
        list.add("set_permission_mode default", s(&r, &["response", "subtype"]) == "success", "");
    }

    // F. AskUserQuestion.
    if want("question") {
        c.prompt(&uuid(), "Use the AskUserQuestion tool to ask me one question, 'Which colour?', with options Red and Blue. Then reply with the colour I chose.").await?;
        let (id, req) = c.until_prompt("AskUserQuestion").await?;
        let q = req["input"]["questions"][0]["question"].as_str().unwrap_or("Which colour?").to_string();
        list.add("can_use_tool AskUserQuestion", s(&req, &["tool_name"]) == "AskUserQuestion", format!("questions={}", req["input"]["questions"]));
        let mut input = req["input"].clone();
        input["answers"] = json!({ q: "Blue" });
        c.reply(&id, json!({"behavior":"allow","updatedInput":input})).await?;
        let res = c.until_result().await?;
        list.add("question answered", s(&res, &["result"]).to_lowercase().contains("blue"), format!("result={:?}", s(&res, &["result"])));
    }

    // G. MCP elicitation.
    if want("elicit") {
        c.prompt(&uuid(), "Call the elicit_colour tool on the spike MCP server, then reply with exactly what it returned.").await?;
        let mut saw_form = false;
        loop {
            match c.until("elicitation", |f| s(f, &["type"]) == "result").await? {
                Event::Prompt { request_id, request } if s(&request, &["subtype"]) == "can_use_tool" => {
                    println!("  allowing {}", s(&request, &["tool_name"]));
                    c.reply(&request_id, json!({"behavior":"allow","updatedInput":request["input"]})).await?;
                }
                Event::Prompt { request_id, request } => {
                    saw_form = s(&request, &["subtype"]) == "elicitation";
                    list.add("control_request elicitation", saw_form, format!("server={} message={:?} schema={}", request["mcp_server_name"], s(&request, &["message"]), request["requested_schema"]));
                    c.reply(&request_id, json!({"action":"accept","content":{"colour":"blue"}})).await?;
                }
                Event::Frame(f) => { list.add("elicitation turn", saw_form && s(&f, &["result"]).contains("blue"), format!("result={:?}", s(&f, &["result"]))); break; }
            }
        }
    }

    // H. Interrupt while a permission prompt is pending -> control_cancel_request.
    if want("cancel") {
        c.prompt(&uuid(), "Use the Bash tool to run exactly `touch c.txt && sleep 30`.").await?;
        let (id, _req) = c.until_prompt("sleep permission").await?;
        c.control(&uuid(), json!({"subtype":"interrupt"})).await?;
        let mut cancel_seen = false;
        let res = loop {
            let f = c.until_frame("cancel/result", |f| matches!(s(f, &["type"]), "control_cancel_request" | "result")).await?;
            if s(&f, &["type"]) == "control_cancel_request" { cancel_seen = kind_id(&f) == id || f["request_id"].as_str() == Some(&id); continue; }
            break f;
        };
        list.add("interrupt with pending prompt", res["subtype"] == "error_during_execution", format!("control_cancel_request for pending id={cancel_seen}; result subtype={}", s(&res, &["subtype"])));
    }

    // I. Interrupt mid-stream.
    if want("interrupt") {
        c.prompt(&uuid(), "Write the numbers from one to three hundred in words, one per line.").await?;
        c.until_frame("first text delta", |f| s(f, &["type"]) == "stream_event" && s(f, &["event", "delta", "type"]) == "text_delta").await?;
        c.control(&uuid(), json!({"subtype":"interrupt"})).await?;
        let res = c.until_result().await?;
        list.add("interrupt mid-stream", res["subtype"] == "error_during_execution", format!("subtype={} is_error={}", s(&res, &["subtype"]), res["is_error"]));
    }

    // J. Background task and stop_task.
    if want("task") {
        c.prompt(&uuid(), "Use the Bash tool with run_in_background set to true to run exactly `touch d.txt && sleep 120`. Then reply started.").await?;
        let task_id;
        loop {
            match c.until("task_started", |f| s(f, &["type"]) == "system" && s(f, &["subtype"]) == "task_started").await? {
                Event::Prompt { request_id, request } => c.reply(&request_id, json!({"behavior":"allow","updatedInput":request["input"]})).await?,
                Event::Frame(f) => { task_id = s(&f, &["task_id"]).to_string(); list.add("system task_started", !task_id.is_empty(), format!("task_id={task_id} type={}", f["task_type"])); break; }
            }
        }
        c.until_result().await?;
        c.control(&uuid(), json!({"subtype":"stop_task","task_id":task_id})).await?;
        let f = c.until_frame("task stopped", |f| s(f, &["type"]) == "system" && matches!(s(f, &["subtype"]), "task_notification" | "task_updated") && f.to_string().contains("stopped")).await?;
        list.add("stop_task", true, format!("{} status={}", s(&f, &["subtype"]), f["status"]));
        // A notification of the stopped task may wake a turn; let it settle.
        while let Some(_) = c.next(Duration::from_secs(8)).await {}
    }

    // K. Resume in a new process.
    let counts_first = c.p.counts.clone();
    let code = c.p.close_stdin_and_wait(Duration::from_secs(20)).await?;
    list.add("clean exit on stdin close", code == Some(0), format!("exit={code:?}"));
    let mut c2 = Claude::launch(&cwd, &captures, "claude-resume", &sid, true, "default", &empty_mcp)?;
    c2.control_ok("patterm_initialize", json!({"subtype":"initialize"})).await?;
    let ur = uuid();
    c2.prompt(&ur, "What codeword did I ask you to remember? Reply with the codeword only.").await?;
    // A resumed session can first emit a zero-turn result with no
    // user_message_uuid (an orphaned background task reported as stopped).
    // Like the TS host, only a result naming this prompt settles it.
    let mut stray = 0;
    let res = loop {
        let f = c2.until_result().await?;
        if s(&f, &["user_message_uuid"]) == ur { break f; }
        stray += 1;
        println!("  stray result before ours: num_turns={} user_message_uuid={}", f["num_turns"], f["user_message_uuid"]);
    };
    list.add("stray results before resumed prompt", true, format!("{stray}"));
    list.add("resume in new process", s(&res, &["result"]).contains("PAPAYA"), format!("result={:?} session_id={}", s(&res, &["result"]), s(&res, &["session_id"])));
    let counts_second = c2.p.counts.clone();
    c2.p.close_stdin_and_wait(Duration::from_secs(20)).await.ok();

    println!("\n==== frame types seen (first process) ====");
    for (k, v) in &counts_first { println!("{v:5}  {k}"); }
    println!("\n==== frame types seen (resumed process) ====");
    for (k, v) in &counts_second { println!("{v:5}  {k}"); }
    list.print();
    Ok(())
}
