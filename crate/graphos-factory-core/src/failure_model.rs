//! The failure model: how a source tells a caller that a whole call failed
//! (Phase 9e, ADR 0141).
//!
//! A connector treats every 2xx answer as a success unless an `isSuccess`
//! expression says otherwise. A vendor that reports a failure inside a 2xx
//! body (Slack's `{"ok": false}`) then reaches the caller as nulls with no
//! error. How a source reports failure is a judgement, recorded in
//! `selection.yaml` as `defaults.failure` with an optional per-operation
//! `failure:` override, drafted `confirmed: false` by `selection draft` and
//! confirmed with the user like an envelope:
//!
//! ```yaml
//! defaults:
//!   failure:
//!     signal: body-flag   # http-status | body-flag | body-code | error-object
//!     path: ok            # the body property that carries it
//!     success: true       # body-flag / body-code: the value a success carries
//!     message: error      # optional: where the vendor's message is
//!     code: error_code    # optional: its machine-readable code
//!     extensions:         # optional: more of the failure body for a caller
//!       requestId: request_id
//!     confirmed: true
//! ```
//!
//! This module reads the declaration and the source evidence. It decides
//! nothing about the schema: lint compares the two with the connector's
//! `isSuccess` and `errors`, and the agent writes those.
//!
//! Partial failure, where a successful answer reports some failed items, is
//! not a signal here. It stays in `data` as a field, because a declared
//! error alongside data reaches a caller only when the router running the
//! connector answers it directly.

use crate::json::{get, get_arr, get_obj, get_str, truthy, Object};
use serde_json::Value;
use std::collections::HashSet;

/// How a whole-call failure arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// A non-2xx status, the connector default: no `isSuccess`.
    HttpStatus,
    /// A boolean at `path` holding `success` on success (Slack's `ok`).
    BodyFlag,
    /// A code or status value at `path` equal to `success` (one value or a
    /// list) on success, anything else on failure.
    BodyCode,
    /// An object at `path` that is present (non-null) only on failure.
    ErrorObject,
}

impl Signal {
    pub fn parse(s: &str) -> Option<Signal> {
        match s {
            "http-status" => Some(Signal::HttpStatus),
            "body-flag" => Some(Signal::BodyFlag),
            "body-code" => Some(Signal::BodyCode),
            "error-object" => Some(Signal::ErrorObject),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Signal::HttpStatus => "http-status",
            Signal::BodyFlag => "body-flag",
            Signal::BodyCode => "body-code",
            Signal::ErrorObject => "error-object",
        }
    }

    /// Whether the signal is read from the body, so `isSuccess` must read it.
    pub fn in_body(&self) -> bool {
        !matches!(self, Signal::HttpStatus)
    }
}

/// One step of a body path: a property, or `[]`, an array's items. The
/// signal's `path` takes properties only; `message` and `code` may cross an
/// array (`errors[].message`, `[].message` for a body that is an array).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Prop(String),
    Item,
}

/// Parses `errors[].message`, `[].message` or `error.code`. `None` for
/// anything else: an empty segment, a name that is not an identifier, an
/// index.
pub fn parse_path(path: &str) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    let mut rest = path;
    let ident = |s: &str| {
        let mut c = s.chars();
        c.next()
            .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
            && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    };
    let mut first = true;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("[]") {
            steps.push(Step::Item);
            rest = r;
        } else {
            if !first {
                rest = rest.strip_prefix('.')?;
            }
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            if !ident(&rest[..end]) {
                return None;
            }
            steps.push(Step::Prop(rest[..end].to_string()));
            rest = &rest[end..];
        }
        first = false;
    }
    (!steps.is_empty()).then_some(steps)
}

/// The properties of a path, its `[]` steps dropped: what lint compares an
/// expression's reads against.
pub fn props(steps: &[Step]) -> Vec<String> {
    steps
        .iter()
        .filter_map(|s| match s {
            Step::Prop(p) => Some(p.clone()),
            Step::Item => None,
        })
        .collect()
}

/// One `failure:` block, as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub signal: Signal,
    /// Dotted, relative to the body root: `ok`, `error.code`.
    pub path: Option<String>,
    /// body-flag / body-code: the value (or values) a success carries.
    pub success: Option<Value>,
    /// body-code: the value (or values) a failure carries, for a source
    /// whose other values are not all successes (an asynchronous job that
    /// is `PENDING` or `RUNNING` has not failed). Exclusive with `success`.
    pub failing: Option<Value>,
    /// Where the vendor's message is, in the order to try: different
    /// statuses can carry different bodies. Empty when none is declared.
    pub message: Vec<String>,
    /// Where the vendor's machine-readable error code is, in the order to
    /// try, like `message`. Empty when none is declared.
    pub code: Vec<String>,
    /// More of the failure body to hand a caller, as `errors.extensions`
    /// entries: each name with its paths, tried in order. Declared order.
    pub extensions: Vec<(String, Vec<String>)>,
    /// Whether a failure signal beside a non-null payload is a partial
    /// answer that stays data (the default). `false` for a write whose
    /// failure body echoes what was sent rather than what happened.
    pub partial: bool,
    pub confirmed: bool,
}

impl Model {
    pub fn from_value(v: &Value) -> Option<Model> {
        let signal = Signal::parse(get_str(v, "signal")?)?;
        let paths = |v: Option<&Value>| -> Vec<String> {
            match v {
                Some(Value::String(m)) => vec![m.clone()],
                Some(Value::Array(ms)) => ms
                    .iter()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            }
        };
        let message = paths(get(v, "message"));
        let extensions = get_obj(v, "extensions")
            .into_iter()
            .flatten()
            .map(|(name, p)| (name.clone(), paths(Some(p))))
            .filter(|(_, p)| !p.is_empty())
            .collect();
        Some(Model {
            signal,
            path: get_str(v, "path").map(str::to_string),
            success: get(v, "success").cloned(),
            failing: get(v, "failing").cloned(),
            message,
            code: paths(get(v, "code")),
            extensions,
            partial: get(v, "partial").and_then(Value::as_bool).unwrap_or(true),
            confirmed: truthy(get(v, "confirmed")),
        })
    }

    /// The path's segments, empty when none is declared.
    pub fn steps(&self) -> Vec<String> {
        split(self.path.as_deref())
    }

    /// Each declared message path, parsed; one that does not parse is left
    /// out.
    pub fn message_paths(&self) -> Vec<Vec<Step>> {
        self.message.iter().filter_map(|m| parse_path(m)).collect()
    }

    /// Each declared code path, parsed, as [`Model::message_paths`].
    pub fn code_paths(&self) -> Vec<Vec<Step>> {
        self.code.iter().filter_map(|c| parse_path(c)).collect()
    }

    /// Every path the `errors` block reads, each with what it is for, as
    /// lint and `failure apply` name it: `message`, `code`, `extension
    /// requestId`.
    pub fn mapped_paths(&self) -> Vec<(String, &str)> {
        let mut out: Vec<(String, &str)> = Vec::new();
        out.extend(
            self.message
                .iter()
                .map(|m| ("message".to_string(), m.as_str())),
        );
        out.extend(self.code.iter().map(|c| ("code".to_string(), c.as_str())));
        for (name, paths) in &self.extensions {
            out.extend(
                paths
                    .iter()
                    .map(|p| (format!("extension {}", name), p.as_str())),
            );
        }
        out
    }

    /// The `extensions` names the `errors` block writes itself, or the
    /// router does: a declared extension may not take one.
    pub const RESERVED_EXTENSIONS: [&'static str; 3] = ["code", "vendorCode", "httpStatus"];

    /// Declared extension names that are reserved or not GraphQL names.
    pub fn bad_extension_names(&self) -> Vec<&str> {
        self.extensions
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| {
                Self::RESERVED_EXTENSIONS.contains(n)
                    || !n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
            .collect()
    }

    /// One line naming the model, for messages: `body-flag ok = true`.
    pub fn describe(&self) -> String {
        match (self.signal, self.path.as_deref()) {
            (Signal::HttpStatus, _) => "http-status".to_string(),
            (Signal::ErrorObject, Some(p)) => format!("error-object at {}", p),
            (s, Some(p)) => match (&self.success, &self.failing) {
                (Some(v), _) => format!("{} {} = {}", s.label(), p, crate::json::compact(v)),
                (None, Some(v)) => {
                    format!("{} {} fails on {}", s.label(), p, crate::json::compact(v))
                }
                (None, None) => format!("{} {}", s.label(), p),
            },
            (s, None) => s.label().to_string(),
        }
    }

    /// Whether a response body reads as this model's failure. `None` when
    /// the body does not carry the signal (the status then decides) or the
    /// model reads none. An error object fails when it is present, not
    /// null and not empty: a source that sends `errors: []` on every
    /// success has not failed.
    pub fn body_fails(&self, body: &Value) -> Option<bool> {
        let at = lookup(body, &self.steps());
        let listed = |list: &Value, v: &Value| match list {
            Value::Array(values) => values.contains(v),
            one => v == one,
        };
        match self.signal {
            Signal::HttpStatus => None,
            Signal::ErrorObject => Some(at.is_some_and(|v| match v {
                Value::Null => false,
                Value::Array(a) => !a.is_empty(),
                Value::Object(o) => !o.is_empty(),
                Value::String(s) => !s.is_empty(),
                _ => true,
            })),
            Signal::BodyFlag | Signal::BodyCode => {
                let v = at?;
                match (&self.success, &self.failing) {
                    (Some(success), _) => Some(!listed(success, v)),
                    (None, Some(failing)) => Some(listed(failing, v)),
                    (None, None) => None,
                }
            }
        }
    }

    /// Whether an operation's 2xx body is a failure, given where its
    /// payload sits ([`payload_path`]): a failure signal beside a non-null
    /// payload is a partial answer and stays data, unless the model says
    /// `partial: false`.
    pub fn answer_fails(&self, body: &Value, payload: Option<&[String]>) -> Option<bool> {
        let fails = self.body_fails(body)?;
        if fails {
            if let Some(p) = self.partial_payload(payload) {
                if lookup(body, p).is_some_and(|v| !v.is_null()) {
                    return Some(false);
                }
            }
        }
        Some(fails)
    }

    /// The payload a partial answer is read from: only when the model reads
    /// the body, allows partial answers, and the payload is apart from the
    /// signal. A connector that selects the signal itself (`$.ok` as a
    /// Boolean field) has no payload beside it: `ok: false` is the failure,
    /// not data.
    fn partial_payload<'a>(&self, payload: Option<&'a [String]>) -> Option<&'a [String]> {
        let p = payload.filter(|p| !p.is_empty())?;
        let signal = self.steps();
        let overlaps = |a: &[String], b: &[String]| a.len() <= b.len() && b[..a.len()] == *a;
        (self.signal.in_body() && self.partial && !overlaps(p, &signal) && !overlaps(&signal, p))
            .then_some(p)
    }
}

fn split(path: Option<&str>) -> Vec<String> {
    path.map(|p| {
        p.split('.')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

fn lookup<'a>(body: &'a Value, steps: &[String]) -> Option<&'a Value> {
    let mut at = body;
    for s in steps {
        at = at.get(s.as_str())?;
    }
    Some(at)
}

/// Where an operation's payload sits, read from its connector's
/// selection: `data.order` for `$.data.order { … }` or `$.data.order`, when
/// that one rooted path is the whole selection. `None` when the selection
/// reads fields from the body itself (`id name`), several roots, or a path
/// through a method: then the payload is the whole body, which is never
/// null, and a failure signal cannot sit beside it as a partial answer.
pub fn payload_path(selection: &str) -> Option<Vec<String>> {
    let text: String = selection
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let rest = text.trim().strip_prefix("$.")?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(rest.len());
    let steps: Vec<String> = rest[..end].split('.').map(str::to_string).collect();
    if steps
        .iter()
        .any(|s| s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()))
    {
        return None;
    }
    let after = rest[end..].trim();
    if after.is_empty() {
        return Some(steps);
    }
    // One `{ … }` that closes at the selection's end.
    if !after.starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    for (i, c) in after.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return (i == after.len() - 1).then_some(steps);
                }
            }
            _ => {}
        }
    }
    None
}

/// The status half of every generated `isSuccess`: a 2xx answer.
pub const STATUS_2XX: &str = "$status->gte(200)->and($status->lt(300))";

/// A body path as a mapping-language read: `$.error.code`,
/// `$.errors->first.message`, `$->first.message` for a body that is an
/// array.
pub fn render_path(steps: &[Step]) -> String {
    let mut out = String::from("$");
    for s in steps {
        match s {
            Step::Prop(p) => {
                out.push('.');
                out.push_str(p);
            }
            Step::Item => out.push_str("->first"),
        }
    }
    out
}

/// A JSON value as a mapping-language literal that sits inside a GraphQL
/// `"…"` string: strings single-quoted, so no double quote needs escaping.
fn literal(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Array(a) => format!("[{}]", a.iter().map(literal).collect::<Vec<_>>().join(", ")),
        other => crate::json::compact(other),
    }
}

/// The test of one value against a list from the model: `->eq(v)` for one
/// value, `->in([…])` for several.
fn one_of(list: &Value) -> String {
    match list {
        Value::Array(values) if values.len() == 1 => format!("->eq({})", literal(&values[0])),
        Value::Array(_) => format!("->in({})", literal(list)),
        one => format!("->eq({})", literal(one)),
    }
}

impl Model {
    /// The `isSuccess` that implements this model, as the expression inside
    /// the directive's string. Every form has the same shape: the body can
    /// only make a call fail, a body without the signal decides by the
    /// status, and every read of the body has a `??` fallback before the
    /// expression ends, because a method does not run on a missing key and
    /// a missing result is a failure.
    ///
    /// `under_body_source` is whether the `@source` this operation's
    /// `@connect` sits under reads the body: an `http-status` operation
    /// there needs a status-only `isSuccess`, since a `@connect` cannot
    /// unset its `@source`'s. `None` when no `isSuccess` is wanted, or when
    /// the model lacks what it needs (no `path`; body-flag or body-code
    /// with neither `success` nor `failing`).
    pub fn is_success(
        &self,
        under_body_source: bool,
        payload: Option<&[String]>,
    ) -> Option<String> {
        let base = self.signal_is_success(under_body_source)?;
        match self.partial_payload(payload) {
            // A non-null payload is the answer, whatever the signal says;
            // only the status can still fail it. `?? 0` turns a missing or
            // null payload into the arm that applies the signal.
            Some(p) => Some(format!(
                "$($.{} ?? 0)->match([0, {}], [@, {}])",
                p.join("."),
                base,
                STATUS_2XX
            )),
            _ => Some(base),
        }
    }

    /// [`Model::is_success`] without a payload: the signal and the status.
    fn signal_is_success(&self, under_body_source: bool) -> Option<String> {
        let path = || -> Option<String> {
            let p = self.path.as_deref()?;
            Some(render_path(&parse_path(p)?))
        };
        match self.signal {
            Signal::HttpStatus => under_body_source.then(|| format!("$({})", STATUS_2XX)),
            Signal::BodyFlag | Signal::BodyCode => {
                let p = path()?;
                let test = match (&self.success, &self.failing) {
                    (Some(success), _) => one_of(success),
                    (None, Some(failing)) => format!("{}->not", one_of(failing)),
                    (None, None) => return None,
                };
                Some(format!(
                    "$({}{}->and({}) ?? {})",
                    p, test, STATUS_2XX, STATUS_2XX
                ))
            }
            // Absent, null and empty (`[]`, `{}`, `""`) all size to 0.
            Signal::ErrorObject => Some(format!(
                "$({} ?? [])->size->eq(0)->and({})",
                path()?,
                STATUS_2XX
            )),
        }
    }

    /// The `errors` block that carries the vendor's reason, as directive
    /// argument text, or `None` when the model declares neither a message
    /// nor a code. The message tries each declared path in order and ends
    /// in `'<label> request failed'`, because several statuses on every API
    /// answer with no body at all.
    pub fn errors_block(&self, label: &str) -> Option<String> {
        let messages: Vec<String> = self
            .message_paths()
            .iter()
            .map(|s| render_path(s))
            .collect();
        // One path reads as itself; several are tried in order.
        let read = |steps: Vec<Vec<Step>>| -> Option<String> {
            let rendered: Vec<String> = steps.iter().map(|s| render_path(s)).collect();
            match rendered.len() {
                0 => None,
                1 => rendered.into_iter().next(),
                _ => Some(format!("$({})", rendered.join(" ?? "))),
            }
        };
        let code = read(self.code_paths());
        let extras: Vec<(String, String)> = self
            .extensions
            .iter()
            .filter_map(|(name, paths)| {
                let steps = paths.iter().filter_map(|p| parse_path(p)).collect();
                read(steps).map(|r| (name.clone(), r))
            })
            .collect();
        if messages.is_empty() && code.is_none() && extras.is_empty() {
            return None;
        }
        let fallback = literal(&Value::from(format!("{} request failed", label)));
        let message = messages
            .into_iter()
            .chain(std::iter::once(fallback))
            .collect::<Vec<_>>()
            .join(" ?? ");
        let mut extensions = String::new();
        if let Some(code) = code {
            // Beside the router's own `code` (CONNECTOR_FETCH and the like),
            // never over it: a caller keeps the router's classification.
            extensions.push_str(&format!("    vendorCode: {}\n", code));
        }
        for (name, read) in extras {
            extensions.push_str(&format!("    {}: {}\n", name, read));
        }
        extensions.push_str("    httpStatus: $status\n");
        Some(format!(
            "errors: {{\n    message: \"$({})\"\n    extensions: \"\"\"\n{}    \"\"\"\n  }}",
            message, extensions
        ))
    }
}

/// Samples under a model (ADR 0146). `scaffold` builds a 2xx body by
/// filling every documented property, so under a model read from the body
/// its "success" carries the failure signal (an error object filled in, a
/// flag at its failing value). These turn a sampled body into the success
/// and the failure the model describes. `alternatives` are the values the
/// source documents for the signal's property (an `enum`), tried in order
/// when the model's own `success` or `failing` list does not name the one
/// to write.
impl Model {
    /// Makes a sampled 2xx body a success: an error object left out (a
    /// success does not carry one, and `null` would be a value the source
    /// never sends), a flag or a code at a value the model reads as success.
    pub fn make_success(&self, body: &mut Value, alternatives: &[Value]) -> Result<(), String> {
        let steps = self.signal_steps()?;
        match self.signal {
            Signal::HttpStatus => return Ok(()),
            Signal::ErrorObject => remove_at(body, &steps),
            Signal::BodyFlag | Signal::BodyCode => {
                let current = lookup(body, &steps).cloned();
                let value = match (&self.success, &self.failing) {
                    (Some(success), _) => first_of(success),
                    (None, Some(failing)) => current
                        .filter(|c| !listed(failing, c))
                        .or_else(|| {
                            alternatives
                                .iter()
                                .find(|a| !listed(failing, a))
                                .cloned()
                        })
                        .ok_or_else(|| {
                            format!(
                                "the model names only failing values for `{}` and the source documents no other; set a success value by hand",
                                steps.join(".")
                            )
                        })?,
                    (None, None) => {
                        return Err(format!(
                            "the model names no success or failing value for `{}`",
                            steps.join(".")
                        ))
                    }
                };
                set_at(body, &steps, value)?;
            }
        }
        match self.body_fails(body) {
            Some(true) => Err(format!(
                "the sample still reads as a failure under {}",
                self.describe()
            )),
            _ => Ok(()),
        }
    }

    /// Makes a sampled 2xx body the failure the model describes: the error
    /// object present (the sampled one kept, else one carrying the declared
    /// message and code), a flag or code at a failing value, the first
    /// declared message and the code filled where they are missing, and a
    /// payload beside the signal nulled when the model reads a non-null one
    /// as a partial answer that stays data.
    pub fn make_failure(
        &self,
        body: &mut Value,
        alternatives: &[Value],
        payload: Option<&[String]>,
    ) -> Result<(), String> {
        let steps = self.signal_steps()?;
        match self.signal {
            Signal::HttpStatus => return Err("an http-status model reads no body".to_string()),
            Signal::ErrorObject => {
                if self.body_fails(body) != Some(true) {
                    set_at(body, &steps, Value::Object(Object::new()))?;
                }
            }
            Signal::BodyFlag | Signal::BodyCode => {
                let value = match (&self.success, &self.failing) {
                    (_, Some(failing)) => first_of(failing),
                    (Some(success), None) => match first_of(success) {
                        Value::Bool(b) => Value::Bool(!b),
                        one => alternatives
                            .iter()
                            .find(|a| !listed(success, a))
                            .cloned()
                            .unwrap_or_else(|| match one {
                                Value::Number(n) => {
                                    Value::from(
                                        n.as_i64().map_or(-1, |i| if i == 0 { 1 } else { -i }),
                                    )
                                }
                                _ => Value::from("FAILED"),
                            }),
                    },
                    (None, None) => {
                        return Err(format!(
                            "the model names no success or failing value for `{}`",
                            steps.join(".")
                        ))
                    }
                };
                set_at(body, &steps, value)?;
            }
        }
        let fills = self
            .message
            .first()
            .map(|m| (m.as_str(), "failed"))
            .into_iter()
            .chain(self.code.first().map(|c| (c.as_str(), "FAILED")));
        for (path, placeholder) in fills {
            let Some(parsed) = parse_path(path) else {
                continue;
            };
            if parsed.contains(&Step::Item) {
                continue;
            }
            let at = props(&parsed);
            if lookup(body, &at).is_none() {
                let leaf = at.last().cloned().unwrap_or_default();
                // A path the body cannot hold (a scalar in the way) is left
                // out: the message is optional, the signal is not.
                let _ = set_at(body, &at, Value::from(format!("{}-{}", leaf, placeholder)));
            }
        }
        if self.answer_fails(body, payload) == Some(false) {
            if let Some(p) = self.partial_payload(payload) {
                set_at(body, p, Value::Null)?;
            }
        }
        match self.answer_fails(body, payload) {
            Some(true) => Ok(()),
            _ => Err(format!(
                "the sample does not read as a failure under {}",
                self.describe()
            )),
        }
    }

    fn signal_steps(&self) -> Result<Vec<String>, String> {
        let steps = self.steps();
        if steps.is_empty() && self.signal.in_body() {
            return Err(format!(
                "the {} model declares no path",
                self.signal.label()
            ));
        }
        Ok(steps)
    }
}

fn listed(list: &Value, v: &Value) -> bool {
    match list {
        Value::Array(values) => values.contains(v),
        one => v == one,
    }
}

fn first_of(list: &Value) -> Value {
    match list {
        Value::Array(values) => values.first().cloned().unwrap_or(Value::Null),
        one => one.clone(),
    }
}

/// Writes `value` at `steps`, creating the objects on the way. Err when a
/// value that is not an object is in the way.
fn set_at(body: &mut Value, steps: &[String], value: Value) -> Result<(), String> {
    let Some((last, parents)) = steps.split_last() else {
        return Err("an empty path".to_string());
    };
    let mut at = body;
    for (i, s) in parents.iter().enumerate() {
        let Value::Object(o) = at else {
            return Err(format!("`{}` is not an object", steps[..i].join(".")));
        };
        at = o
            .entry(s.clone())
            .or_insert_with(|| Value::Object(Object::new()));
    }
    match at {
        Value::Object(o) => {
            o.insert(last.clone(), value);
            Ok(())
        }
        _ => Err(format!("`{}` is not an object", parents.join("."))),
    }
}

/// Removes the value at `steps`, if the body carries one.
fn remove_at(body: &mut Value, steps: &[String]) {
    let Some((last, parents)) = steps.split_last() else {
        return;
    };
    let mut at = body;
    for s in parents {
        match at.get_mut(s.as_str()) {
            Some(next) => at = next,
            None => return,
        }
    }
    if let Value::Object(o) = at {
        o.remove(last);
    }
}

/// The first property of `steps` that `body` lacks, as the path up to and
/// including it: what a connector selection that reads `steps` reports as
/// missing. `None` when the body carries the whole path.
pub fn first_missing(body: &Value, steps: &[String]) -> Option<Vec<String>> {
    let mut at = body;
    for (i, s) in steps.iter().enumerate() {
        match at.get(s.as_str()) {
            Some(next) => at = next,
            None => return Some(steps[..=i].to_vec()),
        }
    }
    None
}

/// Where `steps` crosses an array without a `[]` in a documented body
/// shape: the index to insert one at, the first such place. A path that
/// leaves the documented properties is not judged.
fn unmarked_array(steps: &[Step], root: &Value, shapes: &Object) -> Option<usize> {
    let is_array = |v: &Value| get_str(v, "type") == Some("array") || get(v, "items").is_some();
    let mut at = deref(root, shapes);
    for (i, step) in steps.iter().enumerate() {
        match step {
            Step::Prop(p) => {
                if is_array(&at) {
                    return Some(i);
                }
                at = deref(get_obj(&at, "properties")?.get(p)?, shapes);
            }
            Step::Item => at = deref(get(&at, "items")?, shapes),
        }
    }
    None
}

/// A declared message or code path that crosses an array the source
/// documents without `[]`, with the spelling that marks it: `errors.message`
/// over `errors: [{message}]` reads a list, not the first message, so it
/// should be `errors[].message`. Read against the operation's documented
/// error bodies, and its success body when `in_body` (a body model's
/// failure arrives in that shape).
pub fn unmarked_array_path(
    path: &str,
    op: &Value,
    shapes: &Object,
    in_body: bool,
) -> Option<String> {
    let mut steps = parse_path(path)?;
    let mut roots: Vec<Value> = get_arr(op, "errors")
        .into_iter()
        .flatten()
        .filter_map(|e| get_str(e, "shape_ref").map(|r| serde_json::json!({ "$ref": r })))
        .collect();
    if in_body {
        roots.extend(success_body(op));
    }
    let mut changed = false;
    // Each insertion can expose the next array beneath it.
    for _ in 0..8 {
        let Some(i) = roots.iter().find_map(|r| unmarked_array(&steps, r, shapes)) else {
            break;
        };
        steps.insert(i, Step::Item);
        changed = true;
    }
    changed.then(|| {
        let mut out = String::new();
        for s in &steps {
            match s {
                Step::Prop(p) => {
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.push_str(p);
                }
                Step::Item => out.push_str("[]"),
            }
        }
        out
    })
}

/// The workspace's declared model, `defaults.failure`.
pub fn declared(selection: &Value) -> Option<Model> {
    get(selection, "defaults")
        .and_then(|d| get(d, "failure"))
        .and_then(Model::from_value)
}

/// The model that governs one operation: its own `failure:` block, else the
/// workspace's.
pub fn effective(selection: &Value, key: &str) -> Option<Model> {
    get_obj(selection, "operations")
        .and_then(|ops| ops.get(key))
        .and_then(|e| get(e, "failure"))
        .and_then(Model::from_value)
        .or_else(|| declared(selection))
}

fn deref(v: &Value, shapes: &Object) -> Value {
    let mut seen = HashSet::new();
    let mut at = v.clone();
    while let Some(r) = get_str(&at, "$ref") {
        let name = r.rsplit('/').next().unwrap_or(r).to_string();
        if !seen.insert(name.clone()) {
            break;
        }
        match shapes.get(&name) {
            Some(next) => at = next.clone(),
            None => break,
        }
    }
    at
}

fn requires(shape: &Value, key: &str) -> bool {
    get_arr(shape, "required")
        .into_iter()
        .flatten()
        .any(|r| r.as_str() == Some(key))
}

/// The one literal a property is pinned to (`const`, or a one-value `enum`),
/// through `$ref`s.
fn pinned_bool(property: &Value, shapes: &Object) -> Option<bool> {
    let p = deref(property, shapes);
    let literal = match get(&p, "const") {
        Some(c) => c.clone(),
        None => match get_arr(&p, "enum") {
            Some(e) if e.len() == 1 => e[0].clone(),
            _ => return None,
        },
    };
    literal.as_bool()
}

/// The documented success body of an operation: the branch the inventory
/// resolved for a success/error union, else the 2xx shape.
fn success_body(op: &Value) -> Option<Value> {
    let response = get(op, "response")?;
    if let Some(branch) = get(response, "referenced_shape") {
        return Some(match branch.as_str() {
            Some(r) => serde_json::json!({ "$ref": r }),
            None => branch.clone(),
        });
    }
    get_str(response, "shape_ref").map(|r| serde_json::json!({ "$ref": r }))
}

/// The bodies an operation documents beside its success body, each resolved
/// through `$ref`s: every error response (any status, `default` included),
/// and every other branch of a `oneOf`/`anyOf` 2xx response, which is how a
/// source that answers a failure with a 200 documents it.
fn other_bodies(op: &Value, shapes: &Object, success: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = get_arr(op, "errors")
        .into_iter()
        .flatten()
        .filter_map(|e| get_str(e, "shape_ref"))
        .map(|r| deref(&serde_json::json!({ "$ref": r }), shapes))
        .collect();
    if let Some(r) = get(op, "response").and_then(|r| get_str(r, "shape_ref")) {
        let whole = deref(&serde_json::json!({ "$ref": r }), shapes);
        for key in ["oneOf", "anyOf"] {
            for branch in get_arr(&whole, key).into_iter().flatten() {
                let branch = deref(branch, shapes);
                if &branch != success {
                    out.push(branch);
                }
            }
        }
    }
    out
}

/// Does `body` require `name`, pinned to the literal `v`?
fn pins(body: &Value, name: &str, v: bool, shapes: &Object) -> bool {
    requires(body, name)
        && get_obj(body, "properties")
            .and_then(|p| p.get(name))
            .and_then(|p| pinned_bool(p, shapes))
            == Some(v)
}

/// The source's own statement of a body flag: the success body requires a
/// boolean property pinned to one literal, and another body the same
/// operation documents (an error response, or the other branch of a
/// success/error union) requires it pinned to the other. Returns
/// `(property, success value)`. Read from literals the document pins, never
/// from a property's name.
pub fn spec_flag(op: &Value, shapes: &Object) -> Option<(String, bool)> {
    let success = deref(&success_body(op)?, shapes);
    let props = get_obj(&success, "properties")?;
    let others = other_bodies(op, shapes, &success);
    for (name, prop) in props {
        if !requires(&success, name) {
            continue;
        }
        let Some(v) = pinned_bool(prop, shapes) else {
            continue;
        };
        if others.iter().any(|e| pins(e, name, !v, shapes)) {
            return Some((name.clone(), v));
        }
    }
    None
}

/// The source's own statement of where a failure's message is: every
/// failure body the operation documents that requires a free string
/// property beside the flag requires exactly one, and they agree. Under a
/// body flag the failure bodies are the ones pinning the flag the other way;
/// with none, the error responses. Read from what the document requires,
/// never from a property's name.
pub fn spec_message(op: &Value, shapes: &Object, flag: Option<&(String, bool)>) -> Option<String> {
    let success = success_body(op)
        .map(|b| deref(&b, shapes))
        .unwrap_or(Value::Null);
    let bodies: Vec<Value> = match flag {
        Some((path, v)) => other_bodies(op, shapes, &success)
            .into_iter()
            .filter(|b| pins(b, path, !*v, shapes))
            .collect(),
        None => get_arr(op, "errors")
            .into_iter()
            .flatten()
            .filter_map(|e| get_str(e, "shape_ref"))
            .map(|r| deref(&serde_json::json!({ "$ref": r }), shapes))
            .collect(),
    };
    let mut found: Option<String> = None;
    for body in &bodies {
        let strings: Vec<&String> = get_obj(body, "properties")
            .into_iter()
            .flatten()
            .filter(|(name, prop)| {
                let p = deref(prop, shapes);
                requires(body, name)
                    && flag.map(|(f, _)| f != *name).unwrap_or(true)
                    && get_str(&p, "type") == Some("string")
                    && get(&p, "const").is_none()
                    && get(&p, "enum").is_none()
            })
            .map(|(name, _)| name)
            .collect();
        match (strings.as_slice(), &found) {
            ([], _) => {}
            ([one], None) => found = Some((*one).clone()),
            ([one], Some(f)) if *one == f => {}
            _ => return None,
        }
    }
    found
}

/// What the source documents across the included operations: how many
/// state a body flag, which one (when they agree), and how many there are;
/// likewise the failure body's message property.
pub struct SpecEvidence {
    pub flag: Option<(String, bool)>,
    pub flagged: usize,
    pub included: usize,
    pub message: Option<String>,
    pub messaged: usize,
}

/// The one value every entry agrees on, if any.
fn agreed<T: Clone + PartialEq>(all: &[T]) -> Option<T> {
    all.first().cloned().filter(|f| all.iter().all(|g| g == f))
}

pub fn spec_evidence(selection: &Value, inventory: &Value) -> SpecEvidence {
    let shapes = get_obj(inventory, "shapes").cloned().unwrap_or_default();
    let ops = get_arr(inventory, "operations")
        .cloned()
        .unwrap_or_default();
    let mut included_ops: Vec<&Value> = Vec::new();
    for (key, entry) in get_obj(selection, "operations").into_iter().flatten() {
        if !truthy(get(entry, "include")) {
            continue;
        }
        if let Some(op) = ops.iter().find(|o| get_str(o, "key") == Some(key.as_str())) {
            included_ops.push(op);
        }
    }
    let flags: Vec<(String, bool)> = included_ops
        .iter()
        .filter_map(|op| spec_flag(op, &shapes))
        .collect();
    let flag = agreed(&flags);
    let messages: Vec<String> = included_ops
        .iter()
        .filter_map(|op| spec_message(op, &shapes, flag.as_ref()))
        .collect();
    SpecEvidence {
        flag,
        flagged: flags.len(),
        included: included_ops.len(),
        message: agreed(&messages),
        messaged: messages.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn slack_like() -> (Value, Object) {
        let shapes: Object = serde_json::from_value(json!({
            "OkTrue": {"type": "boolean", "enum": [true]},
            "OkFalse": {"type": "boolean", "enum": [false]},
            "OpenResponse": {"type": "object", "required": ["ok", "channel"],
                "properties": {"ok": {"$ref": "#/shapes/OkTrue"}, "channel": {"type": "object"}}},
            "OpenError": {"type": "object", "required": ["ok", "error"],
                "properties": {"ok": {"$ref": "#/shapes/OkFalse"}, "error": {"type": "string"}}}
        }))
        .unwrap();
        let op = json!({
            "key": "post:/conversations.open",
            "response": {"status": "200", "content_type": "application/json", "shape_ref": "#/shapes/OpenResponse"},
            "errors": [{"status": "default", "shape_ref": "#/shapes/OpenError"}]
        });
        (op, shapes)
    }

    #[test]
    fn a_flag_pinned_opposite_in_an_error_response_is_the_spec_flag() {
        let (op, shapes) = slack_like();
        assert_eq!(spec_flag(&op, &shapes), Some(("ok".to_string(), true)));
    }

    /// The literal decides, not the name: a required boolean the error
    /// response does not pin the other way is no flag.
    #[test]
    fn a_pinned_boolean_with_no_opposite_is_not_a_flag() {
        let (mut op, shapes) = slack_like();
        op["errors"] = json!([]);
        assert_eq!(spec_flag(&op, &shapes), None);
    }

    #[test]
    fn a_body_flag_reads_failure_from_the_value() {
        let m = Model::from_value(
            &json!({"signal": "body-flag", "path": "ok", "success": true, "confirmed": true}),
        )
        .unwrap();
        assert_eq!(
            m.body_fails(&json!({"ok": false, "error": "missing_scope"})),
            Some(true)
        );
        assert_eq!(m.body_fails(&json!({"ok": true})), Some(false));
        assert_eq!(m.body_fails(&json!({"channel": {}})), None);
    }

    #[test]
    fn a_body_code_accepts_a_list_of_success_values() {
        let m = Model::from_value(
            &json!({"signal": "body-code", "path": "status.code", "success": [0, 200]}),
        )
        .unwrap();
        assert_eq!(m.body_fails(&json!({"status": {"code": 0}})), Some(false));
        assert_eq!(m.body_fails(&json!({"status": {"code": 1003}})), Some(true));
    }

    #[test]
    fn a_path_marks_array_items_with_brackets() {
        assert_eq!(
            parse_path("errors[].message"),
            Some(vec![
                Step::Prop("errors".into()),
                Step::Item,
                Step::Prop("message".into())
            ])
        );
        assert_eq!(
            parse_path("[].message"),
            Some(vec![Step::Item, Step::Prop("message".into())])
        );
        assert_eq!(parse_path("error.code").map(|s| s.len()), Some(2));
        for bad in [
            "",
            "errors.",
            ".x",
            "errors[0].message",
            "a..b",
            "1a",
            "a[]b",
        ] {
            assert_eq!(parse_path(bad), None, "{}", bad);
        }
        assert_eq!(
            render_path(&parse_path("errors[].message").unwrap()),
            "$.errors->first.message"
        );
        assert_eq!(
            render_path(&parse_path("[].message").unwrap()),
            "$->first.message"
        );
    }

    /// A failing list fails on its values only; anything else, or nothing,
    /// is not the body's failure.
    #[test]
    fn a_body_code_can_name_its_failing_values() {
        let m = Model::from_value(&json!({"signal": "body-code", "path": "status.state",
            "failing": ["FAILED", "CANCELED"]}))
        .unwrap();
        assert_eq!(
            m.body_fails(&json!({"status": {"state": "FAILED"}})),
            Some(true)
        );
        assert_eq!(
            m.body_fails(&json!({"status": {"state": "RUNNING"}})),
            Some(false)
        );
        assert_eq!(m.body_fails(&json!({"status": {}})), None);
        assert_eq!(
            m.describe(),
            "body-code status.state fails on [\"FAILED\",\"CANCELED\"]"
        );
    }

    #[test]
    fn a_message_may_be_a_list_and_a_code_is_read() {
        let m = Model::from_value(&json!({"signal": "http-status",
            "message": ["errors[].message", "message"], "code": "errors[].code"}))
        .unwrap();
        assert_eq!(m.message, vec!["errors[].message", "message"]);
        assert_eq!(
            m.errors_block("Widget Co").unwrap(),
            "errors: {\n    message: \"$($.errors->first.message ?? $.message ?? 'Widget Co request failed')\"\n    extensions: \"\"\"\n    vendorCode: $.errors->first.code\n    httpStatus: $status\n    \"\"\"\n  }"
        );
        assert_eq!(m.is_success(false, None), None);
        assert_eq!(
            m.is_success(true, None).as_deref(),
            Some("$($status->gte(200)->and($status->lt(300)))")
        );
        let none = Model::from_value(&json!({"signal": "http-status"})).unwrap();
        assert_eq!(none.errors_block("Widget Co"), None);
    }

    /// A code may be a list, tried in order like a message, and the model
    /// may carry more extensions, printed after `vendorCode` in declared
    /// order. A model with only extensions still prints a block.
    #[test]
    fn a_code_may_be_a_list_and_extensions_are_carried() {
        let m = Model::from_value(&json!({"signal": "http-status",
            "message": "error.message",
            "code": ["status.error.error_code", "error_code"],
            "extensions": {"requestId": "request_id", "parameter": ["errors[].parameter", "parameter"]}}))
        .unwrap();
        assert_eq!(m.code, vec!["status.error.error_code", "error_code"]);
        assert_eq!(
            m.errors_block("Widget Co").unwrap(),
            "errors: {\n    message: \"$($.error.message ?? 'Widget Co request failed')\"\n    extensions: \"\"\"\n    vendorCode: $($.status.error.error_code ?? $.error_code)\n    requestId: $.request_id\n    parameter: $($.errors->first.parameter ?? $.parameter)\n    httpStatus: $status\n    \"\"\"\n  }"
        );
        let names: Vec<String> = m
            .mapped_paths()
            .into_iter()
            .map(|(w, p)| format!("{} {}", w, p))
            .collect();
        assert_eq!(
            names,
            vec![
                "message error.message",
                "code status.error.error_code",
                "code error_code",
                "extension requestId request_id",
                "extension parameter errors[].parameter",
                "extension parameter parameter",
            ]
        );
        let only = Model::from_value(
            &json!({"signal": "http-status", "extensions": {"requestId": "request_id"}}),
        )
        .unwrap();
        assert!(only
            .errors_block("Widget Co")
            .unwrap()
            .contains("    requestId: $.request_id\n"));
        let bad = Model::from_value(&json!({"signal": "http-status",
            "extensions": {"code": "x", "vendorCode": "y", "1st": "z", "ok_name": "w"}}))
        .unwrap();
        assert_eq!(bad.bad_extension_names(), vec!["code", "vendorCode", "1st"]);
    }

    /// Every printed form falls back with `??` before the expression ends,
    /// and a quote in a value cannot end the GraphQL string.
    #[test]
    fn every_generated_is_success_falls_back_on_a_missing_read() {
        for model in [
            json!({"signal": "body-flag", "path": "ok", "success": true}),
            json!({"signal": "body-flag", "path": "error", "failing": true}),
            json!({"signal": "body-code", "path": "code", "success": [0, 200]}),
            json!({"signal": "body-code", "path": "status.state", "failing": ["it's"]}),
        ] {
            let e = Model::from_value(&model)
                .unwrap()
                .is_success(false, None)
                .unwrap();
            assert!(e.contains(&format!(" ?? {})", STATUS_2XX)), "{}", e);
            assert!(!e.contains('"'), "{}", e);
        }
        let e = Model::from_value(&json!({"signal": "error-object", "path": "error"}))
            .unwrap()
            .is_success(false, None)
            .unwrap();
        assert!(e.starts_with("$($.error ?? [])"), "{}", e);
        assert_eq!(
            Model::from_value(&json!({"signal": "body-code", "path": "code"}))
                .unwrap()
                .is_success(false, None),
            None
        );
    }

    #[test]
    fn an_error_object_fails_only_when_present() {
        let m = Model::from_value(&json!({"signal": "error-object", "path": "error"})).unwrap();
        assert_eq!(
            m.body_fails(&json!({"data": {}, "error": {"message": "x"}})),
            Some(true)
        );
        assert_eq!(
            m.body_fails(&json!({"data": {}, "error": null})),
            Some(false)
        );
        assert_eq!(m.body_fails(&json!({"data": {}})), Some(false));
        for empty in [json!([]), json!({}), json!("")] {
            assert_eq!(m.body_fails(&json!({"error": empty})), Some(false));
        }
        assert_eq!(
            m.body_fails(&json!({"error": [{"message": "x"}]})),
            Some(true)
        );
        assert_eq!(m.body_fails(&json!({"error": "denied"})), Some(true));
    }

    #[test]
    fn the_payload_is_the_one_rooted_path_a_selection_reads() {
        let p = |s: &str| payload_path(s).map(|v| v.join("."));
        assert_eq!(
            p("$.data.order {\n  id\n  buyer { id }\n}").as_deref(),
            Some("data.order")
        );
        assert_eq!(
            p("  # the order\n$.data.users").as_deref(),
            Some("data.users")
        );
        for none in [
            "id\nname",
            "$.data.order { id } extra",
            "$.data.items->first { id }",
            "items: $.data.items { id }",
            "$.data { a } $.b { c }",
            "$ { id }",
        ] {
            assert_eq!(p(none), None, "{}", none);
        }
    }

    /// A failure signal beside a non-null payload is a partial answer,
    /// unless the model says `partial: false`; a null payload is not one.
    #[test]
    fn a_signal_beside_a_payload_is_partial() {
        let payload = vec!["data".to_string(), "order".to_string()];
        let m = Model::from_value(&json!({"signal": "error-object", "path": "errors"})).unwrap();
        let partial = json!({"data": {"order": {"id": "1"}}, "errors": [{"message": "x"}]});
        let failed = json!({"data": {"order": null}, "errors": [{"message": "x"}]});
        assert_eq!(m.answer_fails(&partial, Some(&payload)), Some(false));
        assert_eq!(m.answer_fails(&failed, Some(&payload)), Some(true));
        assert_eq!(m.answer_fails(&partial, None), Some(true));
        let off = Model::from_value(
            &json!({"signal": "error-object", "path": "errors", "partial": false}),
        )
        .unwrap();
        assert_eq!(off.answer_fails(&partial, Some(&payload)), Some(true));
        assert_eq!(
            m.is_success(false, Some(&payload)).as_deref(),
            Some("$($.data.order ?? 0)->match([0, $($.errors ?? [])->size->eq(0)->and($status->gte(200)->and($status->lt(300)))], [@, $status->gte(200)->and($status->lt(300))])")
        );
        assert_eq!(
            off.is_success(false, Some(&payload)),
            off.is_success(false, None)
        );
        // The payload is the signal itself: no partial answer.
        let flag =
            Model::from_value(&json!({"signal": "body-flag", "path": "ok", "success": true}))
                .unwrap();
        let ok = vec!["ok".to_string()];
        assert_eq!(
            flag.answer_fails(&json!({"ok": false}), Some(&ok)),
            Some(true)
        );
        assert_eq!(
            flag.is_success(false, Some(&ok)),
            flag.is_success(false, None)
        );
        let nested = Model::from_value(&json!({"signal": "body-code", "path": "status.state",
            "failing": ["FAILED"]}))
        .unwrap();
        let status = vec!["status".to_string()];
        assert_eq!(
            nested.answer_fails(&json!({"status": {"state": "FAILED"}}), Some(&status)),
            Some(true)
        );
        // A status model has no partial answer: a non-2xx fails.
        let status = Model::from_value(&json!({"signal": "http-status"})).unwrap();
        assert_eq!(
            status.is_success(true, Some(&payload)),
            status.is_success(true, None)
        );
    }

    /// `errors.message` over a documented `errors: [{message}]` reads a
    /// list; the spelling that marks the array is offered.
    #[test]
    fn a_path_crossing_a_documented_array_is_marked() {
        let shapes: Object = serde_json::from_value(json!({
            "Err": {"type": "object", "properties": {"errors": {"type": "array",
                "items": {"type": "object", "properties": {"message": {"type": "string"}}}}}},
            "Root": {"type": "array", "items": {"type": "object", "properties": {"message": {"type": "string"}}}}
        }))
        .unwrap();
        let op = json!({"errors": [{"status": "400", "shape_ref": "#/shapes/Err"}]});
        assert_eq!(
            unmarked_array_path("errors.message", &op, &shapes, false).as_deref(),
            Some("errors[].message")
        );
        assert_eq!(
            unmarked_array_path("errors[].message", &op, &shapes, false),
            None
        );
        assert_eq!(unmarked_array_path("detail", &op, &shapes, false), None);
        let root = json!({"errors": [{"status": "400", "shape_ref": "#/shapes/Root"}]});
        assert_eq!(
            unmarked_array_path("message", &root, &shapes, false).as_deref(),
            Some("[].message")
        );
    }
}
