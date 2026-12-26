//! The tools agents call over MCP, and what each tells the catalogue.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use patterm_protocol::changes::ChangeTopic;
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::value::RawValue;

use super::schema;
use super::{Availability, Call, Caller};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};

type Handler = Arc<
    dyn Fn(Call, Value) -> Pin<Box<dyn Future<Output = AppResult<Box<RawValue>>> + Send>>
        + Send
        + Sync,
>;

/// What a call does, which sets its MCP annotations, its code-mode
/// permission default and the client data it makes stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Changes nothing.
    Read,
    /// Changes Patterm's records.
    Write,
    /// Loses work or stops something. Code mode asks before running it.
    Destructive,
}

/// Why a tool is off for a caller, or `None` while it's on. An unavailable
/// tool leaves that caller's catalogue and refuses its calls. The caller is
/// `None` for a catalogue listed without an identity.
pub type Unavailable = fn(Option<&Caller>, &Availability) -> Option<String>;

/// A description that depends on the caller, such as `help`'s in code mode.
pub type Describe = fn(Option<&Caller>) -> Cow<'static, str>;

/// A refusal for arguments, given before they're checked against the
/// schema, such as `routine_run_now`'s for a `host` it doesn't advertise.
pub type Precheck = fn(&Value) -> Option<&'static str>;

/// One registered tool.
pub struct Tool {
    pub name: &'static str,
    pub namespace: &'static str,
    pub description: &'static str,
    pub usage_notes: &'static [&'static str],
    pub effect: Effect,
    /// Owner tools: neither listed to agents nor callable by them.
    pub hidden: bool,
    /// What replaced a tool Patterm no longer offers. Agents that learnt of it
    /// before an update may still call it, and are told this instead.
    retired: Option<&'static str>,
    hints: Hints,
    changes: Option<&'static [ChangeTopic]>,
    unavailable: Option<Unavailable>,
    describe: Option<Describe>,
    pub input_schema: Value,
    handler: Handler,
}

impl Tool {
    /// The client data a successful call makes stale, even when it changed
    /// nothing. Writes that don't say make the workbench and session
    /// context stale.
    pub fn changes(&self) -> &'static [ChangeTopic] {
        match (self.changes, self.effect) {
            (Some(topics), _) => topics,
            (None, Effect::Read) => &[],
            (None, Effect::Write | Effect::Destructive) => {
                &[ChangeTopic::Workbench, ChangeTopic::Context]
            }
        }
    }

    /// Why the tool is off for this caller, if it is.
    pub fn unavailable(
        &self,
        caller: Option<&Caller>,
        availability: &Availability,
    ) -> Option<String> {
        self.unavailable
            .and_then(|unavailable| unavailable(caller, availability))
    }

    /// Whether agents may be told of the tool at all.
    fn is_offered(&self) -> bool {
        !self.hidden && self.retired.is_none()
    }

    /// The catalogue entry, described for `caller`.
    pub fn descriptor(&self, caller: Option<&Caller>) -> Descriptor {
        Descriptor {
            name: self.name,
            namespace: self.namespace,
            description: self
                .describe
                .map_or(Cow::Borrowed(self.description), |describe| describe(caller)),
            input_schema: self.input_schema.clone(),
            usage_notes: self.usage_notes,
            annotations: Annotations {
                destructive_hint: self.effect == Effect::Destructive,
                read_only_hint: self.effect == Effect::Read,
                idempotent_hint: self.hints.idempotent,
                open_world_hint: self.hints.open_world,
            },
        }
    }

    /// Runs the tool, returning its result as JSON text: `execute` passes on
    /// strings a `serde_json::Value` can't hold, such as lone surrogates.
    pub async fn run(&self, call: Call, args: Value) -> AppResult<Box<RawValue>> {
        (self.handler)(call, args).await
    }
}

/// A tool as the catalogue and `help` show it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub name: &'static str,
    pub namespace: &'static str,
    pub description: Cow<'static, str>,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub usage_notes: &'static [&'static str],
    pub annotations: Annotations,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    pub destructive_hint: bool,
    pub read_only_hint: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// MCP's other annotations, which a few tools state.
#[derive(Clone, Copy, Debug, Default)]
struct Hints {
    idempotent: Option<bool>,
    open_world: Option<bool>,
}

/// Every tool, by name. Built once in `configure`, where each area adds its
/// tools, then shared.
#[derive(Clone, Default)]
pub struct Tools {
    tools: Arc<BTreeMap<&'static str, Tool>>,
    availability: Arc<RwLock<Availability>>,
}

impl Tools {
    pub fn build(register: impl FnOnce(&mut Registry)) -> Self {
        let mut registry = Registry::default();
        register(&mut registry);
        Self {
            tools: Arc::new(registry.tools),
            availability: Arc::default(),
        }
    }

    /// The settings a catalogue needs beyond the caller, as last read.
    pub fn availability(&self) -> RwLockReadGuard<'_, Availability> {
        self.availability
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces the settings a catalogue needs beyond the caller.
    pub fn set_availability(&self, availability: Availability) {
        *self
            .availability
            .write()
            .unwrap_or_else(PoisonError::into_inner) = availability;
    }

    /// Re-reads the settings a catalogue needs beyond the caller. Call it at
    /// start-up and after the owner saves them.
    pub async fn refresh_availability(&self, db: &Database) -> AppResult<()> {
        self.set_availability(Availability::read(db).await?);
        Ok(())
    }

    /// Any tool, hidden ones included: for Patterm's own calls.
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    /// A tool an agent may call: listed, and on for this caller.
    pub fn public(&self, name: &str, caller: &Caller) -> AppResult<&Tool> {
        let tool = self
            .tools
            .get(name)
            .filter(|tool| !tool.hidden)
            .ok_or_else(|| AppError::refused(format!("unknown MCP tool {name}")))?;
        match tool
            .unavailable(Some(caller), &self.availability())
            .or_else(|| tool.retired.map(str::to_owned))
        {
            Some(reason) => Err(AppError::refused(reason)),
            None => Ok(tool),
        }
    }

    /// What replaced a tool this caller could use before it was retired.
    pub fn replacement(&self, name: &str, caller: &Caller) -> Option<&'static str> {
        let tool = self.tools.get(name)?;
        tool.retired.filter(|_| {
            tool.unavailable(Some(caller), &self.availability())
                .is_none()
        })
    }

    /// The tools listed to `caller`, by name. Without one, as for
    /// OpenCode's shared helper, the tools on for no caller.
    pub fn listed<'a>(&'a self, caller: Option<&'a Caller>) -> impl Iterator<Item = &'a Tool> + 'a {
        let availability = self.availability();
        self.tools.values().filter(move |tool| {
            tool.is_offered() && tool.unavailable(caller, &availability).is_none()
        })
    }

    /// Every tool, hidden ones included, by name.
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.tools.keys().copied()
    }

    /// Every tool some agent may be offered, by name: those neither hidden nor
    /// retired, whoever they are on for.
    pub fn offered(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.tools
            .values()
            .filter(|tool| tool.is_offered())
            .map(|tool| tool.name)
    }

    /// Runs an agent's call to a listed tool, then tells clients what it
    /// made stale.
    pub async fn call_public(
        &self,
        name: &str,
        args: Value,
        call: Call,
    ) -> AppResult<Box<RawValue>> {
        let tool = self.public(name, &call.caller)?;
        // A read of an agent on a paired host runs there.
        if let Some(routed) = super::tools::hosts::route(&call.app, name, &args, &call.caller).await
        {
            return Ok(serde_json::value::to_raw_value(&routed?)?);
        }
        let app = Arc::clone(&call.app);
        let caller = Arc::clone(&call.caller);
        let started = std::time::Instant::now();
        let result = tool.run(call, args).await;
        crate::telemetry::observe_tool(&app, tool, &caller, result.is_ok(), started);
        let result = result?;
        if !tool.changes().is_empty() {
            events::dispatch(
                &app,
                DataChanged {
                    topics: tool.changes().to_vec(),
                },
            )
            .await;
        }
        Ok(result)
    }
}

/// Collects tools while the application is configured.
#[derive(Default)]
pub struct Registry {
    tools: BTreeMap<&'static str, Tool>,
}

impl Registry {
    /// Starts a tool. Its input schema comes from the handler's argument
    /// type when [`ToolBuilder::handle`] registers it.
    pub fn tool(
        &mut self,
        name: &'static str,
        namespace: &'static str,
        description: &'static str,
    ) -> ToolBuilder<'_> {
        ToolBuilder {
            registry: self,
            name,
            namespace,
            description,
            usage_notes: &[],
            effect: Effect::Write,
            hidden: false,
            retired: None,
            hints: Hints::default(),
            changes: None,
            unavailable: None,
            describe: None,
            precheck: None,
        }
    }
}

#[must_use = "a tool is registered by `handle`"]
pub struct ToolBuilder<'a> {
    registry: &'a mut Registry,
    name: &'static str,
    namespace: &'static str,
    description: &'static str,
    usage_notes: &'static [&'static str],
    effect: Effect,
    hidden: bool,
    retired: Option<&'static str>,
    hints: Hints,
    changes: Option<&'static [ChangeTopic]>,
    unavailable: Option<Unavailable>,
    describe: Option<Describe>,
    precheck: Option<Precheck>,
}

impl ToolBuilder<'_> {
    /// Says whether the tool reaches outside Patterm (`openWorldHint`).
    pub fn open_world(mut self, open: bool) -> Self {
        self.hints.open_world = Some(open);
        self
    }

    /// Marks a call that does nothing more when repeated (`idempotentHint`).
    pub fn idempotent(mut self) -> Self {
        self.hints.idempotent = Some(true);
        self
    }

    pub fn usage(mut self, notes: &'static [&'static str]) -> Self {
        self.usage_notes = notes;
        self
    }

    pub fn reads(mut self) -> Self {
        self.effect = Effect::Read;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.effect = Effect::Destructive;
        self
    }

    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// Takes the tool out of the catalogue. Calls get `replacement`, which
    /// says what to use instead.
    pub fn retired(mut self, replacement: &'static str) -> Self {
        self.retired = Some(replacement);
        self
    }

    /// The client data a successful call makes stale, when not the default.
    pub fn changes(mut self, topics: &'static [ChangeTopic]) -> Self {
        self.changes = Some(topics);
        self
    }

    pub fn unavailable(mut self, unavailable: Unavailable) -> Self {
        self.unavailable = Some(unavailable);
        self
    }

    pub fn describe(mut self, describe: Describe) -> Self {
        self.describe = Some(describe);
        self
    }

    pub fn precheck(mut self, precheck: Precheck) -> Self {
        self.precheck = Some(precheck);
        self
    }

    /// Registers the tool. `A` is its arguments: its JSON Schema is the
    /// tool's input schema, every call is checked against it, then serde
    /// reads it. Absent arguments read as `{}`.
    ///
    /// # Panics
    ///
    /// When the name isn't snake_case or is taken: a startup invariant.
    pub fn handle<A, R, F, Fut>(self, handler: F)
    where
        A: DeserializeOwned + JsonSchema + Send + 'static,
        R: Serialize + 'static,
        F: Fn(Call, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = AppResult<R>> + Send + 'static,
    {
        assert!(
            is_snake_case(self.name),
            "MCP tool {} must be snake_case",
            self.name
        );
        let name = self.name;
        let precheck = self.precheck;
        let handler = Arc::new(handler);
        let input_schema = schema::input_schema::<A>();
        let validator =
            Arc::new(schema::compile(&input_schema).expect("registered MCP tool schema is valid"));
        let tool = Tool {
            name,
            namespace: self.namespace,
            description: self.description,
            usage_notes: self.usage_notes,
            effect: self.effect,
            hidden: self.hidden,
            retired: self.retired,
            hints: self.hints,
            changes: self.changes,
            unavailable: self.unavailable,
            describe: self.describe,
            input_schema,
            handler: Arc::new(move |call, args| {
                let handler = Arc::clone(&handler);
                let validator = Arc::clone(&validator);
                Box::pin(async move {
                    let args = if args.is_null() {
                        Value::Object(Default::default())
                    } else {
                        args
                    };
                    if let Some(refusal) = precheck.and_then(|precheck| precheck(&args)) {
                        return Err(AppError::refused(refusal));
                    }
                    schema::validate_compiled(&validator, &args).map_err(|problem| {
                        AppError::refused(format!("invalid arguments for {name}: {problem}"))
                    })?;
                    let args: A = serde_json::from_value(args).map_err(|error| {
                        AppError::refused(format!("invalid arguments for {name}: {error}"))
                    })?;
                    let result = handler(call, args).await?;
                    Ok(serde_json::value::to_raw_value(&result)?)
                })
            }),
        };
        let previous = self.registry.tools.insert(name, tool);
        assert!(previous.is_none(), "duplicate MCP tool {name}");
    }
}

/// Lower-case words joined by underscores, so every harness shows the name
/// agents call.
fn is_snake_case(name: &str) -> bool {
    name.split('_').all(|word| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    }) && name.starts_with(|c: char| c.is_ascii_lowercase())
}
