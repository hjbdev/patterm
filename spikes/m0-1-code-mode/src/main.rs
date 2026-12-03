use std::{
    future::pending,
    io::{self, BufRead, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use psychoscript::{
    Data, Failure, HostFunction, HostString, HostValue, Limits, Namespace, ProgramOptions,
    Resolved, Runtime, Translate, TranslateFunctions, TranslatePromises,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep, sleep_until},
};

type Catalog = Vec<(String, Vec<String>)>;

#[derive(Serialize)]
struct Diagnostic {
    kind: String,
    message: Box<RawValue>,
    suggestions: Box<RawValue>,
}

#[derive(Serialize)]
struct Outcome {
    ok: bool,
    logs: Box<RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Diagnostic>,
}

#[derive(Serialize)]
struct ResultLine<'a> {
    id: &'a str,
    outcome: Outcome,
    truncated: bool,
    ms: f64,
    started: usize,
    completed: usize,
    stopped: usize,
    waiting: usize,
}

// Keep the escaped UTF-16 from psychoscript. A serde_json::Value round trip replaces lone surrogates.
fn raw(data: Data) -> Box<RawValue> {
    RawValue::from_string(data.to_json_string()).expect("psychoscript writes JSON")
}

fn string_array(strings: impl IntoIterator<Item = HostString>) -> Box<RawValue> {
    raw(Data::Array(strings.into_iter().map(Data::String).collect()))
}

#[derive(Deserialize)]
struct Case {
    id: String,
    code: String,
    #[serde(default = "default_budget")]
    budget_ms: u64,
    #[serde(default)]
    cancel: bool,
}

fn default_budget() -> u64 {
    60_000
}

#[derive(Clone, Copy)]
struct Clock {
    until: Instant,
    remaining: Duration,
    waiting: usize,
}

struct Approval(watch::Sender<Clock>);

impl Approval {
    fn begin(clock: watch::Sender<Clock>) -> Self {
        clock.send_modify(|state| {
            if state.waiting == 0 {
                state.remaining = state.until.saturating_duration_since(Instant::now());
            }
            state.waiting += 1;
        });
        Self(clock)
    }
}

impl Drop for Approval {
    fn drop(&mut self) {
        self.0.send_modify(|state| {
            state.waiting -= 1;
            if state.waiting == 0 {
                state.until = Instant::now() + state.remaining;
            }
        });
    }
}

async fn deadline(mut clock: watch::Receiver<Clock>) {
    loop {
        let state = *clock.borrow_and_update();
        if state.waiting > 0 {
            if state.remaining.is_zero() {
                return;
            }
            clock.changed().await.expect("run owns the deadline");
        } else {
            tokio::select! {
                biased;
                change = clock.changed() => change.expect("run owns the deadline"),
                () = sleep_until(state.until) => return,
            }
        }
    }
}

#[derive(Default)]
struct Calls {
    started: AtomicUsize,
    completed: AtomicUsize,
    dropped: AtomicUsize,
    waiting: Notify,
}

struct InFlight(Arc<Calls>, bool);

impl Drop for InFlight {
    fn drop(&mut self) {
        if !self.1 {
            self.0.dropped.fetch_add(1, Relaxed);
        }
    }
}

fn suggestions(target: &str, names: &[String]) -> Vec<String> {
    let target = target.to_lowercase();
    names
        .iter()
        .filter(|name| {
            let name = name.to_lowercase();
            name.contains(&target) || target.contains(&name)
        })
        .take(5)
        .cloned()
        .collect()
}

fn namespace(
    server: String,
    tools: Vec<String>,
    clock: watch::Sender<Clock>,
    calls: Arc<Calls>,
) -> Namespace {
    let names = tools.clone();
    Namespace::new(
        move |path| {
            Ok(if path.is_empty() {
                names.iter().map(HostString::from).collect()
            } else {
                Vec::new()
            })
        },
        move |path| {
            let segments: Vec<_> = path.iter().map(HostString::to_string_lossy).collect();
            let tool = segments.first().map_or("", |name| name.as_ref());
            let label = format!("{server}.{}", segments.join("."));
            if path.len() != 1 {
                return Resolved::from(
                    Failure::missing(format!("{label} is not a tool"))
                        .suggestions(suggestions(tool, &tools)),
                );
            }
            let known = tools.iter().any(|name| name == tool);
            if server == "patterm" && !known {
                return Resolved::from(
                    Failure::missing(format!("Unknown Patterm tool {label}"))
                        .suggestions(suggestions(tool, &tools)),
                );
            }
            let tool = tool.to_owned();
            let available = (!known).then(|| suggestions(&tool, &tools));
            let clock = clock.clone();
            let calls = calls.clone();
            HostFunction::new_async(move |args, _call| {
                let (tool, label, clock, calls, available) = (
                    tool.clone(),
                    label.clone(),
                    clock.clone(),
                    calls.clone(),
                    available.clone(),
                );
                async move {
                    let args = match args.as_slice() {
                        [] | [HostValue::Undefined, ..] => HostValue::object::<&str>([]),
                        [arg @ HostValue::Object(_)] => arg.clone(),
                        _ => return Err(Failure::new(
                            "InvalidArguments",
                            format!(
                                "{label} expects a single arguments object, e.g. {label}({{ ... }})"
                            ),
                        )
                        .into()),
                    };
                    if let Some(available) = available {
                        return Err(Failure::new("UnknownTool", format!("Unknown tool {label}"))
                            .suggestions(available)
                            .into());
                    }
                    calls.started.fetch_add(1, Relaxed);
                    let mut running = InFlight(calls.clone(), false);
                    match tool.as_str() {
                        "spike_approval" | "spike_approval_long" => {
                            let _approval = Approval::begin(clock);
                            calls.waiting.notify_one();
                            let delay = if tool == "spike_approval_long" {
                                430
                            } else {
                                250
                            };
                            sleep(Duration::from_millis(delay)).await;
                        }
                        "spike_work" => sleep(Duration::from_millis(120)).await,
                        "spike_slow" => {
                            calls.waiting.notify_one();
                            sleep(Duration::from_millis(650)).await;
                        }
                        "spike_denied" => {
                            return Err(
                                Failure::new("PermissionDenied", "Stub permission denied").into()
                            );
                        }
                        _ => {}
                    }
                    running.1 = true;
                    calls.completed.fetch_add(1, Relaxed);
                    Ok(HostValue::object([("tool", label.into()), ("args", args)]))
                }
            })
            .into()
        },
    )
}

async fn run<'a>(case: &'a Case, catalog: &Catalog) -> ResultLine<'a> {
    let start = Instant::now();
    let budget = Duration::from_millis(case.budget_ms);
    let (clock, changes) = watch::channel(Clock {
        until: start + budget,
        remaining: budget,
        waiting: 0,
    });
    let calls = Arc::new(Calls::default());
    let (host_calls, host_clock, host_catalog) = (calls.clone(), clock.clone(), catalog.clone());
    let runtime = Runtime::make()
        .limits(Limits {
            max_output_bytes: Some(128_000),
            ..Limits::default()
        })
        .translate(Translate {
            functions: TranslateFunctions::Drop,
            promises: TranslatePromises::Await,
        })
        .globals(move |_| {
            host_catalog
                .iter()
                .map(|(server, names)| {
                    (
                        server.clone(),
                        namespace(
                            server.clone(),
                            names.clone(),
                            host_clock.clone(),
                            host_calls.clone(),
                        ),
                    )
                })
                .collect::<Vec<_>>()
        });
    let cancellation = async {
        if case.cancel {
            calls.waiting.notified().await;
        } else {
            pending::<()>().await;
        }
    };
    let options = ProgramOptions::new();
    let result = tokio::select! {
        biased;
        () = cancellation => Err("Execution cancelled.".to_owned()),
        () = deadline(changes) => Err(format!("Code execution timed out after {} ms.", case.budget_ms)),
        result = runtime.execute_async(case.code.as_str(), &options) =>
            result.map_err(|_| "Execution cancelled.".to_owned()),
    };
    let (outcome, truncated) = match result {
        Ok(result) => {
            let logs = string_array(result.logs);
            let outcome = match result.result {
                Ok(data) => Outcome {
                    ok: true,
                    logs,
                    value: Some(raw(data)),
                    warnings: Some(string_array(result.warnings.into_iter().map(|w| w.message))),
                    error: None,
                },
                Err(error) => Outcome {
                    ok: false,
                    logs,
                    value: None,
                    warnings: None,
                    error: Some(Diagnostic {
                        kind: error.kind.name().to_owned(),
                        message: raw(Data::String(error.message)),
                        suggestions: string_array(error.suggestions),
                    }),
                },
            };
            (outcome, result.truncated)
        }
        Err(message) => (
            Outcome {
                ok: false,
                logs: string_array([]),
                value: None,
                warnings: None,
                error: Some(Diagnostic {
                    kind: "TimeoutOrCancelled".to_owned(),
                    message: raw(Data::from(message)),
                    suggestions: string_array([]),
                }),
            },
            false,
        ),
    };
    ResultLine {
        id: &case.id,
        outcome,
        truncated,
        ms: start.elapsed().as_secs_f64() * 1000.0,
        started: calls.started.load(Relaxed),
        completed: calls.completed.load(Relaxed),
        stopped: calls.dropped.load(Relaxed),
        waiting: clock.borrow().waiting,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let catalog: Catalog =
        serde_json::from_str(&lines.next().expect("catalogue line")?).expect("valid catalogue");
    let mut stdout = io::stdout().lock();
    for line in lines {
        let case: Case = serde_json::from_str(&line?).expect("valid case");
        serde_json::to_writer(&mut stdout, &run(&case, &catalog).await)?;
        writeln!(stdout)?;
    }
    Ok(())
}
