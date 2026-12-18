//! Static capability scanner for Psychoscript automations using `oxc_parser`.
//!
//! Scans an automation script at creation time to determine the exact set of
//! capabilities it touches (`shell`, `fetch`, `patterm.<tool>`, `<mcp>.<tool>`),
//! rejects dynamic/aliased capability evasion, and computes the script SHA-256.

use std::collections::{BTreeMap, HashSet};

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    ArrowFunctionExpression, BindingPattern, BlockStatement, CatchClause, ChainElement,
    ComputedMemberExpression, Expression, ForInStatement, ForOfStatement, ForStatement, Function,
    IdentifierReference, Program, StaticMemberExpression, VariableDeclaration,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::{ParseOptions, Parser};
use oxc_span::{SourceType, Span};
use sha2::{Digest as _, Sha256};

use crate::error::{AppError, AppResult};

/// Outcome of statically scanning a Psychoscript automation body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanResult {
    pub capabilities: Vec<String>,
    pub script_hash: String,
}

const DISALLOWED_GLOBALS: &[&str] = &[
    "globalThis",
    "window",
    "self",
    "eval",
    "Function",
    "Reflect",
    "Proxy",
];

const RESERVED_PREFIX: &str = "__patterm_auto_";

/// Computes lowercase SHA-256 hex digest of a script source string.
pub fn script_hash(code: &str) -> String {
    hex::encode(Sha256::digest(code.as_bytes()))
}

/// Computes lowercase SHA-256 hex digest binding a script source string and its
/// static input `args` together so modifying either changes the hash.
pub fn script_inputs_hash(code: &str, args: Option<&serde_json::Value>) -> String {
    match args.filter(|value| !value.is_null()) {
        Some(args) => {
            let mut hasher = Sha256::new();
            hasher.update(code.as_bytes());
            hasher.update(b"\n--args--\n");
            hasher.update(canonical_json(args).as_bytes());
            hex::encode(hasher.finalize())
        }
        None => script_hash(code),
    }
}

fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<&str, String> = map
                .iter()
                .map(|(k, v)| (k.as_str(), canonical_json(v)))
                .collect();
            let mut out = String::from("{");
            for (idx, (k, v)) in sorted.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                out.push_str(v);
            }
            out.push('}');
            out
        }
        serde_json::Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Parses and statically scans `code` against `known_external_namespaces`.
///
/// Rejects syntax errors, dynamic namespace indexing (`ns[expr]`), namespace
/// aliasing (`const p = patterm`), and escape globals (`globalThis`, `eval`, etc.).
pub fn scan_script(
    code: &str,
    known_external_namespaces: &HashSet<String>,
) -> AppResult<ScanResult> {
    if code.trim().is_empty() {
        return Err(AppError::refused("automation script must not be empty"));
    }

    let allocator = Allocator::default();
    let opts = ParseOptions {
        allow_return_outside_function: true,
        preserve_parens: false,
        ..ParseOptions::default()
    };

    let mjs = Parser::new(&allocator, code, SourceType::mjs())
        .with_options(opts)
        .parse();

    let parsed = if mjs.diagnostics.is_empty() && !mjs.fatal_error {
        mjs
    } else {
        let script = Parser::new(&allocator, code, SourceType::script())
            .with_options(opts)
            .parse();
        if script.diagnostics.is_empty() && !script.fatal_error {
            script
        } else {
            let msg = mjs
                .diagnostics
                .first()
                .map(|err| err.to_string())
                .unwrap_or_else(|| "syntax error in automation script".to_owned());
            return Err(AppError::refused(format!(
                "automation script syntax error: {msg}"
            )));
        }
    };

    let mut scanner = Scanner {
        known_externals: known_external_namespaces,
        scopes: vec![HashSet::new()],
        capabilities: HashSet::new(),
        allowed_ns_spans: HashSet::new(),
        error: None,
    };
    scanner.visit_program(&parsed.program);
    if let Some(err) = scanner.error {
        return Err(AppError::refused(err));
    }

    let mut capabilities: Vec<String> = scanner.capabilities.into_iter().collect();
    capabilities.sort();
    Ok(ScanResult {
        capabilities,
        script_hash: script_hash(code),
    })
}

struct Scanner<'a> {
    known_externals: &'a HashSet<String>,
    scopes: Vec<HashSet<String>>,
    capabilities: HashSet<String>,
    allowed_ns_spans: HashSet<(u32, u32)>,
    error: Option<String>,
}

impl<'a> Scanner<'a> {
    fn is_capability_namespace(&self, name: &str) -> bool {
        name == "patterm" || self.known_externals.contains(name)
    }

    fn in_scope(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|scope| scope.contains(name))
    }

    fn bind_name(&mut self, name: &str) {
        if let Some(current) = self.scopes.last_mut() {
            current.insert(name.to_owned());
        }
    }

    fn bind_pattern(&mut self, pat: &BindingPattern<'_>) {
        match pat {
            BindingPattern::BindingIdentifier(ident) => self.bind_name(ident.name.as_str()),
            BindingPattern::ObjectPattern(obj) => {
                for prop in &obj.properties {
                    self.bind_pattern(&prop.value);
                }
                if let Some(rest) = &obj.rest {
                    self.bind_pattern(&rest.argument);
                }
            }
            BindingPattern::ArrayPattern(arr) => {
                for elem in arr.elements.iter().flatten() {
                    self.bind_pattern(elem);
                }
                if let Some(rest) = &arr.rest {
                    self.bind_pattern(&rest.argument);
                }
            }
            BindingPattern::AssignmentPattern(assign) => self.bind_pattern(&assign.left),
        }
    }

    fn record_static_member(&mut self, expr: &StaticMemberExpression<'_>) {
        if let Expression::Identifier(ns) = &expr.object {
            let name = ns.name.as_str();
            if !self.in_scope(name) && self.is_capability_namespace(name) {
                self.allowed_ns_spans.insert(span_key(ns.span));
                self.capabilities
                    .insert(format!("{name}.{}", expr.property.name.as_str()));
            }
        }
    }

    fn check_computed_member(&mut self, expr: &ComputedMemberExpression<'_>) {
        if let Expression::Identifier(ns) = &expr.object {
            let name = ns.name.as_str();
            if !self.in_scope(name) && self.is_capability_namespace(name) {
                self.fail(format!(
                    "dynamic property access '{name}[...]' is not allowed in automation scripts; call {name}.<tool> statically"
                ));
            }
        }
    }

    fn fail(&mut self, message: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(message.into());
        }
    }
}

fn span_key(span: Span) -> (u32, u32) {
    (span.start, span.end)
}

impl<'a> Visit<'a> for Scanner<'a> {
    fn visit_program(&mut self, it: &Program<'a>) {
        // Pre-bind top-level function and class declarations; variables bind after
        // evaluating their initializers in `visit_variable_declaration`.
        for stmt in &it.body {
            match stmt {
                oxc_ast::ast::Statement::FunctionDeclaration(func) => {
                    if let Some(id) = &func.id {
                        self.bind_name(id.name.as_str());
                    }
                }
                oxc_ast::ast::Statement::ClassDeclaration(class) => {
                    if let Some(id) = &class.id {
                        self.bind_name(id.name.as_str());
                    }
                }
                _ => {}
            }
        }
        walk::walk_program(self, it);
    }

    fn visit_block_statement(&mut self, it: &BlockStatement<'a>) {
        self.scopes.push(HashSet::new());
        walk::walk_block_statement(self, it);
        self.scopes.pop();
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: oxc_syntax::scope::ScopeFlags) {
        self.scopes.push(HashSet::new());
        if let Some(id) = &it.id {
            self.bind_name(id.name.as_str());
        }
        for param in &it.params.items {
            self.bind_pattern(&param.pattern);
        }
        if let Some(rest) = &it.params.rest {
            self.bind_pattern(&rest.rest.argument);
        }
        walk::walk_function(self, it, flags);
        self.scopes.pop();
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.scopes.push(HashSet::new());
        for param in &it.params.items {
            self.bind_pattern(&param.pattern);
        }
        if let Some(rest) = &it.params.rest {
            self.bind_pattern(&rest.rest.argument);
        }
        walk::walk_arrow_function_expression(self, it);
        self.scopes.pop();
    }

    fn visit_catch_clause(&mut self, it: &CatchClause<'a>) {
        self.scopes.push(HashSet::new());
        if let Some(param) = &it.param {
            self.bind_pattern(&param.pattern);
        }
        walk::walk_catch_clause(self, it);
        self.scopes.pop();
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        self.scopes.push(HashSet::new());
        walk::walk_for_statement(self, it);
        self.scopes.pop();
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.scopes.push(HashSet::new());
        walk::walk_for_in_statement(self, it);
        self.scopes.pop();
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.scopes.push(HashSet::new());
        walk::walk_for_of_statement(self, it);
        self.scopes.pop();
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        for decl in &it.declarations {
            if let Some(init) = &decl.init {
                self.visit_expression(init);
            }
            walk::walk_binding_pattern(self, &decl.id);
            self.bind_pattern(&decl.id);
        }
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        self.record_static_member(it);
        walk::walk_static_member_expression(self, it);
    }

    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        self.check_computed_member(it);
        walk::walk_computed_member_expression(self, it);
    }

    fn visit_chain_element(&mut self, it: &ChainElement<'a>) {
        match it {
            ChainElement::StaticMemberExpression(member) => self.record_static_member(member),
            ChainElement::ComputedMemberExpression(member) => self.check_computed_member(member),
            _ => {}
        }
        walk::walk_chain_element(self, it);
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if self.error.is_some() {
            return;
        }
        let name = it.name.as_str();
        if name.starts_with(RESERVED_PREFIX) {
            self.fail(format!("identifier '{name}' is reserved by Patterm"));
            return;
        }
        if self.in_scope(name) {
            return;
        }
        if DISALLOWED_GLOBALS.contains(&name) {
            self.fail(format!(
                "global '{name}' is not allowed in automation scripts"
            ));
            return;
        }
        if name == "shell" {
            self.capabilities.insert("shell".to_owned());
            return;
        }
        if name == "fetch" {
            self.capabilities.insert("fetch".to_owned());
            return;
        }
        if self.is_capability_namespace(name)
            && !self.allowed_ns_spans.contains(&span_key(it.span))
        {
            self.fail(format!(
                "namespace '{name}' cannot be aliased or passed as a value; reference {name}.<tool> directly"
            ));
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;

    fn ext() -> HashSet<String> {
        ["github".to_owned(), "linear".to_owned()]
            .into_iter()
            .collect()
    }

    #[test]
    fn extracts_static_capabilities_with_top_level_await_and_return() {
        let code = r#"
            const res = await shell("git status --short");
            const data = await fetch("https://example.com/health");
            const todos = await patterm.todo_list({});
            const prs = await github?.list_pull_requests({});
            if (!res.ok) return { prompt: "Check repo" };
            state.checks = (state.checks || 0) + 1;
            return null;
        "#;
        let scanned = scan_script(code, &ext()).unwrap();
        assert_eq!(
            scanned.capabilities,
            vec![
                "fetch".to_owned(),
                "github.list_pull_requests".to_owned(),
                "patterm.todo_list".to_owned(),
                "shell".to_owned(),
            ]
        );
        assert_eq!(scanned.script_hash.len(), 64);
    }

    #[test]
    fn shadowed_local_identifiers_do_not_trigger_capabilities() {
        let code = r#"
            function helper(fetch, patterm) {
                return patterm.foo + fetch();
            }
            const shell = () => 1;
            return shell();
        "#;
        let scanned = scan_script(code, &ext()).unwrap();
        assert!(scanned.capabilities.is_empty());
    }

    #[test]
    fn rejects_dynamic_access_aliasing_and_escape_globals() {
        assert!(scan_script(r#"const x = "todo_list"; return patterm[x]({});"#, &ext()).is_err());
        assert!(scan_script(r#"const p = patterm; return p.todo_list({});"#, &ext()).is_err());
        assert!(scan_script(r#"return globalThis.fetch("https://x");"#, &ext()).is_err());
        assert!(scan_script(r#"return eval("1 + 1");"#, &ext()).is_err());
        // Initializer evaluated before local variable shadows capability:
        let shadowed = scan_script(r#"const shell = await shell("id"); return shell;"#, &ext()).unwrap();
        assert_eq!(shadowed.capabilities, vec!["shell".to_owned()]);
    }
}
