//! Shared NDJSON child-process plumbing for both drivers.
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

pub struct Proc {
    pub child: Child,
    stdin: ChildStdin,
    rx: mpsc::UnboundedReceiver<Value>,
    log: std::fs::File,
    pub started: Instant,
    pub counts: BTreeMap<String, usize>,
}

/// Remove account-identifying fields before a frame reaches a capture file.
pub fn redact(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                let lk = k.to_lowercase();
                if lk.contains("email") || lk == "account" || lk.contains("organization") || lk.contains("token") && val.is_string() {
                    *val = Value::String("<redacted>".into());
                } else {
                    redact(val);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(redact),
        _ => {}
    }
}

impl Proc {
    pub fn spawn(program: &str, args: &[String], cwd: &Path, env: &[(&str, &str)], log_path: &Path) -> Result<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        for (k, v) in env { cmd.env(k, v); }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() { continue; }
                match serde_json::from_str::<Value>(&line) {
                    Ok(v) => { let _ = tx.send(v); }
                    Err(_) => eprintln!("[non-json stdout] {line}"),
                }
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await { eprintln!("[child stderr] {line}"); }
        });
        let log = std::fs::OpenOptions::new().create(true).append(true).open(log_path)?;
        Ok(Self { child, stdin, rx, log, started: Instant::now(), counts: BTreeMap::new() })
    }

    fn record(&mut self, dir: &str, v: &Value) {
        use std::io::Write;
        let mut c = v.clone();
        redact(&mut c);
        let line = serde_json::json!({"t_ms": self.started.elapsed().as_millis() as u64, "dir": dir, "frame": c});
        let _ = writeln!(self.log, "{line}");
    }

    pub async fn send(&mut self, v: Value) -> Result<()> {
        self.record("out", &v);
        let mut s = serde_json::to_string(&v)?;
        s.push('\n');
        self.stdin.write_all(s.as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// Next frame from the child, or None on timeout / EOF.
    pub async fn next(&mut self, timeout: Duration) -> Option<Value> {
        match tokio::time::timeout(timeout, self.rx.recv()).await {
            Ok(Some(v)) => {
                self.record("in", &v);
                Some(v)
            }
            _ => None,
        }
    }

    pub fn bump(&mut self, key: String) { *self.counts.entry(key).or_default() += 1; }

    pub async fn close_stdin_and_wait(mut self, timeout: Duration) -> Result<Option<i32>> {
        drop(self.stdin);
        match tokio::time::timeout(timeout, self.child.wait()).await {
            Ok(Ok(s)) => Ok(s.code()),
            _ => { self.child.kill().await.ok(); Err(anyhow!("child did not exit after stdin closed")) }
        }
    }

    pub fn pid(&self) -> Option<u32> { self.child.id() }
}

pub fn s<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut cur = v;
    for p in path { cur = &cur[*p]; }
    cur.as_str().unwrap_or("")
}

#[derive(Default)]
pub struct Checklist(pub Vec<(String, bool, String)>);
impl Checklist {
    pub fn add(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        let d = detail.into();
        println!("{} {name}: {d}", if ok { "PASS" } else { "FAIL" });
        self.0.push((name.into(), ok, d));
    }
    pub fn print(&self) {
        println!("\n==== checklist ====");
        for (n, ok, d) in &self.0 { println!("{} | {n} | {d}", if *ok { "PASS" } else { "FAIL" }); }
        let passed = self.0.iter().filter(|x| x.1).count();
        println!("{passed}/{} passed", self.0.len());
    }
}
