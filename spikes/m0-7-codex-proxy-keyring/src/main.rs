use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::os::unix::net::UnixStream;
use std::{env, thread, time::Duration};
use tungstenite::{Message, WebSocket, client};

struct Rpc {
    socket: WebSocket<UnixStream>,
    next_id: u64,
    deferred: Vec<Value>,
}

impl Rpc {
    fn connect(path: &str) -> Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        let (socket, response) = client("ws://localhost/", stream)?;
        println!("WebSocket status {}", response.status());
        let mut rpc = Self {
            socket,
            next_id: 0,
            deferred: Vec::new(),
        };
        rpc.call(
            "initialize",
            json!({
                "clientInfo":{"name":"patterm-m07","title":"M0.7","version":"0.1"},
                "capabilities":{"experimentalApi":true,"requestAttestation":false}
            }),
        )?;
        rpc.send(json!({"method":"initialized"}))?;
        Ok(rpc)
    }

    fn send(&mut self, value: Value) -> Result<()> {
        self.socket.send(Message::Text(value.to_string().into()))?;
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        loop {
            if let Message::Text(text) = self.socket.read()? {
                return Ok(serde_json::from_str(&text)?);
            }
        }
    }

    fn wait(&mut self, matches: impl Fn(&Value) -> bool) -> Result<Value> {
        if let Some(index) = self.deferred.iter().position(&matches) {
            return Ok(self.deferred.remove(index));
        }
        loop {
            let frame = self.read()?;
            if matches(&frame) {
                return Ok(frame);
            }
            self.deferred.push(frame);
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"id":id,"method":method,"params":params}))?;
        let reply = self.wait(|frame| frame["id"] == id && frame["method"].is_null())?;
        if let Some(err) = reply.get("error") {
            bail!("{method}: {err}");
        }
        println!("{method} ok");
        Ok(reply["result"].clone())
    }

    fn start_turn(&mut self, thread: &Value, prompt: &str) -> Result<Value> {
        let result = self.call(
            "turn/start",
            json!({
                "threadId":thread,"input":[{"type":"text","text":prompt,"text_elements":[]}]
            }),
        )?;
        Ok(result["turn"]["id"].clone())
    }

    fn complete(&mut self, turn: &Value) -> Result<Value> {
        let frame =
            self.wait(|f| f["method"] == "turn/completed" && f["params"]["turn"]["id"] == *turn)?;
        let turn = frame["params"]["turn"].clone();
        println!(
            "turn/completed status={} error={}",
            turn["status"], turn["error"]
        );
        Ok(turn["status"].clone())
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let socket = args.first().context("missing socket path")?;
    let mode = args.get(1).context("missing scenario")?;
    let cwd = env::current_dir()?;
    let mut rpc = Rpc::connect(socket)?;
    if mode == "resume" {
        let id = args.get(2).context("missing thread id")?;
        let result = rpc.call(
            "thread/resume",
            json!({"threadId":id,"cwd":cwd,"excludeTurns":false}),
        )?;
        ensure!(result["thread"]["id"] == *id, "wrong thread resumed");
        let turns = result["thread"]["turns"]
            .as_array()
            .context("missing turns")?;
        ensure!(!turns.is_empty(), "resumed history empty");
        println!("thread/resume same-id persisted-turns={}", turns.len());
        let turn = rpc.start_turn(&json!(id), "Say OK.")?;
        ensure!(rpc.complete(&turn)? == "completed");
        return Ok(());
    }

    let result = rpc.call(
        "thread/start",
        json!({
            "cwd":cwd,"ephemeral":false,"approvalPolicy":"on-request","approvalsReviewer":"user",
            "sandbox":"read-only"
        }),
    )?;
    let thread_id = result["thread"]["id"].clone();
    println!(
        "THREAD_ID={}",
        thread_id.as_str().context("missing thread id")?
    );
    if mode == "proxy" {
        for delay in [0, 1, 10, 4, 25] {
            thread::sleep(Duration::from_secs(delay));
            let result = rpc.call(
                "mcpServer/tool/call",
                json!({
                    "threadId":thread_id,"server":"expiry","tool":"ping","arguments":{}
                }),
            );
            println!("Codex MCP delay={delay}s {result:?}");
            if delay < 2 {
                let value = result?;
                ensure!(value["isError"] != true && value.to_string().contains("pong"));
            }
        }
        return Ok(());
    }
    ensure!(mode == "flow", "unknown scenario");
    let turn = rpc.start_turn(&thread_id, "Run approved printf OK.")?;
    let approval = rpc.wait(|f| {
        f["method"] == "item/commandExecution/requestApproval"
            || f["method"] == "turn/completed" && f["params"]["turn"]["id"] == turn
    })?;
    ensure!(
        approval["method"] == "item/commandExecution/requestApproval",
        "approval missing: {}",
        approval["params"]["turn"]["error"]
    );
    let command = approval["params"]["command"]
        .as_str()
        .context("no approval command")?;
    ensure!(
        command == "printf OK" || command == "/bin/bash -lc 'printf OK'",
        "unexpected approval command {command:?}"
    );
    println!("approval command={command} decision=accept");
    rpc.send(json!({"id":approval["id"],"result":{"decision":"accept"}}))?;
    let completed = rpc.wait(|f| {
        f["method"] == "item/completed"
            && f["params"]["turnId"] == turn
            && f["params"]["item"]["type"] == "commandExecution"
    })?;
    let item = &completed["params"]["item"];
    ensure!(
        item["exitCode"] == 0 && item["aggregatedOutput"] == "OK",
        "unexpected command result: {item}"
    );
    println!("approved command exit=0 stdout=OK");
    ensure!(rpc.complete(&turn)? == "completed");
    let interrupted = rpc.start_turn(&thread_id, "Wait.")?;
    rpc.wait(|f| f["method"] == "turn/started" && f["params"]["turn"]["id"] == interrupted)?;
    thread::sleep(Duration::from_millis(300));
    rpc.call(
        "turn/interrupt",
        json!({"threadId":thread_id,"turnId":interrupted}),
    )?;
    ensure!(rpc.complete(&interrupted)? == "interrupted");
    Ok(())
}
