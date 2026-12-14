//! live-writes — what `live.sh` needs to send a live write, read offline.
//! Called by `live.sh` only; it is not one of the commands a user runs.
//!
//!   live-writes classify [workspace]
//!   live-writes snapshot [workspace] --out DIR
//!   live-writes snapshot-check [workspace] --snapshot DIR
//!   live-writes plan [workspace] [--snapshot DIR]
//!   live-writes target [workspace] [--identity-stdin]
//!   live-writes ledger-list [workspace] [--run ID]
//!   live-writes ledger-append [workspace]          (one JSON entry on stdin)
//!   live-writes ledger-remove [workspace] --run ID --lifecycle NAME
//!
//! `classify` prints one `name<TAB>read|write<TAB>reason` line per case of
//! tests/live.yaml. A case is a write when its document is a mutation, when
//! a root field it selects is an operation the live read test refuses
//! (`live_draft::read_test`: not selected as a Query, read by the inventory
//! as a write, or a connector that sends something other than GET or the
//! verb the inventory records as a read), or when any field it reaches,
//! through fragments and aliases, has a field-level or type-level `@connect`
//! that sends something other than GET or that the inventory reads as a
//! write, or when tests/live.yaml's `effects:` names an operation it selects
//! (a declared side effect is never sent as a read, whatever its verb, and
//! an entry gates its cases even when the rest of it is malformed). A
//! document that does not parse is a read here: the router refuses it and
//! the case fails, as it always has. `live.sh` acts on this class, never on
//! the case's `safety:` label.
//!
//! `snapshot` copies tests/live.yaml, every tests/live/*.graphql and the
//! schema into DIR (regular files only); `plan --snapshot DIR` reads those
//! copies, so what is hashed is what is sent, and `snapshot-check` refuses a
//! run whose workspace files changed after the copy.
//!
//! `plan` prints one JSON object: each case's class, the `writes:` and
//! `lifecycles:` contract checked (`violations`, each with the lint rule
//! that reports it), the write plan in run order (creates and steps in file
//! order, then each cleanup in reverse creation order), its printable
//! `lines`, the plan hash, the write target the decision log holds and
//! whether the hash is approved. Only a decision that is resolved by the
//! user with the answer `approve` counts for the target or the approval.
//!
//! Side effects. `effects:` lists `{operation, effect, what}`: a selected
//! operation, `external`, `irreversible` or `residue`, and one sentence for
//! a person. A case that selects such an operation may stand outside every
//! lifecycle, and so is a case that reaches a connector sending that verb
//! and path, under any field. Each of its argument values is a literal in
//! the document or a variable chained from a lifecycle's create at its id
//! path, or from the identity case at the identity path; never a variable's
//! default, and no argument the schema defaults is left out. A block that
//! is not a list, or an entry with no operation, makes every case a write.
//! `plan` prints its banner
//! (`SIDE EFFECT — <effect>: <what>`) above the case, lists every literal by
//! argument path, and reports under `effects` the decision that permits it:
//! one the user resolved with `approve` whose `write_effect` names the same
//! operation and effect and every one of those literals. `gated` lists what
//! a run without `--side-effects` does not send: each such case, and the
//! create of a lifecycle whose cleanup is one.
//!
//! The plan hash is the sha256 of one canonical JSON document (object keys
//! sorted at every level, no whitespace): `{version: 2, cases: [...], writes,
//! lifecycles, source, base_url, target}`, where each case is `{case,
//! lifecycle, role, document, variables, operations: [{field, connect:
//! [...]}]}` in run order, `document` is the case's document as the GraphQL
//! parser prints it (comments and layout dropped), `variables` is the case's
//! `variables:` mapping, `connect` is each `@connect` on the root field as
//! the parser prints it, `writes` and `lifecycles` are tests/live.yaml's
//! blocks as parsed, `source` is every `@source` directive as printed,
//! `base_url` the real base URL (path included) the run resolves, and
//! `target` the target decision's `{kind, host, identity}` or `{kind, host,
//! host_only: true}`. A standalone side-effect case has `lifecycle: ""` and
//! `role: "effect"`, and the document gains `effects` (the block as parsed)
//! only when tests/live.yaml has one, so a plan with no side effect keeps
//! its hash. YAML key order and whitespace do not move it; any change to
//! what is sent, or to where, does.
//!
//! `target` compares the real base URL's host and, when tests/live.yaml
//! declares an identity case, the value that case read (one line on stdin
//! with `--identity-stdin`, never an argument), with the target decision.
//! Exit 0 match · 1 `write-target-mismatch` · 3 `write-target-undeclared`
//! (no user-approved target, or two that disagree).
//!
//! The ledger is `.factory/live-ledger.jsonl`: one JSON object per resource
//! a live run created, appended (`O_APPEND`, never a rewrite) before the
//! run's next case, and removed once its cleanup passed. An entry names the
//! cleanup case, its resolved variables and the plan hash of the run that
//! wrote it, never a document. Every read and write of it goes through the
//! workspace's `.factory` custody. `ledger-list` exits 1 on a ledger it
//! cannot read, so an unreadable ledger is never taken for an empty one.
//! `ledger-remove` rewrites the file in place: a signal between its
//! truncate and its write can lose entries, the one window that remains.
//!
//! Exit codes: 0 done · 1 the workspace or a file could not be read, or an
//! entry is malformed · 3 (`target`) no target decision. The binary never
//! touches the network.

use crate::args::{Args, Flags};
use crate::decisions::WriteTarget;
use crate::json::{get, get_arr, get_obj, get_str, truthy, Object};
use apollo_compiler::ast;
use apollo_compiler::executable::{ExecutableDocument, Selection, SelectionSet};
use apollo_compiler::schema::ExtendedType;
use apollo_compiler::validation::Valid;
use apollo_compiler::Schema;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: graphos-factory-core live-writes <classify|snapshot|snapshot-check|plan|target|ledger-list|ledger-append|ledger-remove> …   (called by live.sh)
  live-writes classify [workspace]          one `name<TAB>read|write<TAB>reason` line per case of tests/live.yaml
  live-writes snapshot [workspace] --out DIR   copy tests/live.yaml, its documents and the schema into DIR
  live-writes snapshot-check [workspace] --snapshot DIR   exit 1 when a copied file changed since
  live-writes plan [workspace] [--snapshot DIR]   the write contract checked, the write plan, its hash and its approval, as JSON
  live-writes target [workspace] [--identity-stdin]   the real base URL's host and the identity read (stdin), against the target decision
  live-writes ledger-list [workspace] [--run ID]      the ledger's entries, one JSON object per line; exit 1 when it cannot be read
  live-writes ledger-append [workspace]     append the JSON entry on stdin to .factory/live-ledger.jsonl
  live-writes ledger-remove [workspace] --run ID --lifecycle NAME   drop one entry
";

pub const NONE_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &[],
};
pub const SNAPSHOT_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &["out"],
};
pub const PLAN_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &["snapshot"],
};
pub const TARGET_FLAGS: Flags = Flags {
    boolean: &["identity-stdin"],
    valued: &[],
};
pub const LIST_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &["run"],
};
pub const REMOVE_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &["run", "lifecycle"],
};

/// The ledger, under the workspace's `.factory/`.
pub const LEDGER: &str = ".factory/live-ledger.jsonl";

/// `max_writes` when tests/live.yaml gives none.
pub const DEFAULT_MAX_WRITES: u64 = 20;

/// What `plan` hashes, so a change to the hash's inputs is a deliberate one.
const PLAN_VERSION: u64 = 2;

pub fn main(argv: &[String]) -> i32 {
    let (verb, rest) = match argv.split_first() {
        Some((v, r)) => (v.as_str(), r),
        None => {
            eprintln!("live-writes: expected a verb (classify, snapshot, snapshot-check, plan, target, ledger-list, ledger-append, ledger-remove)");
            return 1;
        }
    };
    match verb {
        "classify" => classify_cmd(rest),
        "snapshot" => snapshot_cmd(rest),
        "snapshot-check" => snapshot_check_cmd(rest),
        "plan" => plan_cmd(rest),
        "target" => target_cmd(rest),
        "ledger-list" => ledger_list_cmd(rest),
        "ledger-append" => ledger_append_cmd(rest),
        "ledger-remove" => ledger_remove_cmd(rest),
        other => {
            eprintln!("live-writes: unknown verb {:?}", other);
            1
        }
    }
}

// ── the cases ────────────────────────────────────────────────────────────────

/// A connector's method, path template and body mapping, read from the
/// `@connect` directive's AST, and the directive as the parser prints it.
#[derive(Debug, Clone, Default)]
pub struct Wire {
    pub method: Option<String>,
    pub path: Option<String>,
    pub body: Option<String>,
    pub printed: String,
}

#[derive(Debug, Clone)]
pub struct RootField {
    pub name: String,
    pub args: Vec<(String, ast::Value)>,
    /// Its `@connect` directives.
    pub connects: Vec<Wire>,
    /// Its argument names, from the schema.
    pub takes: Vec<String>,
    /// Arguments and input-object fields the schema gives a default and
    /// the document does not pass, by path: values the request carries
    /// that the document does not show.
    pub hidden_defaults: Vec<String>,
}

/// One case of tests/live.yaml, classified.
#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub safety: Option<String>,
    /// `variables:` — (variable, from, path), in file order.
    pub chains: Vec<(String, String, String)>,
    pub variables: Value,
    pub write: bool,
    pub reason: String,
    /// The selected operations its root fields are.
    pub operations: Vec<String>,
    /// `mutation` or `query` (or `subscription`), per operation.
    pub op_types: Vec<String>,
    pub fields: Vec<RootField>,
    /// Fields below the root its selection reaches that carry a
    /// field-level `@connect`, or whose type has one: `Type.field`.
    pub nested_connects: Vec<String>,
    /// Variable definitions with a default value: (name, default).
    pub defaults: Vec<(String, ast::Value)>,
    /// The document as the parser prints it; `None` when it is missing or
    /// does not parse.
    pub canonical: Option<String>,
    pub missing: bool,
    /// The `effects:` entry of an operation it selects: it has a side effect.
    pub effect: Option<Effect>,
}

/// One `effects:` entry of tests/live.yaml: a selected operation whose
/// request does something the run cannot take back or keep to itself.
/// `effect` and `what` are as written, empty when the entry gives none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effect {
    pub operation: String,
    pub effect: String,
    pub what: String,
}

impl Effect {
    /// `SIDE EFFECT — <effect>: <what>`, the line every plan and report
    /// prints above a case that has one.
    pub fn banner(&self) -> String {
        format!("SIDE EFFECT — {}: {}", self.effect, self.what)
    }
}

/// Everything the instruments read from a workspace.
pub struct Ctx {
    pub sdl: String,
    pub live: Value,
    pub cases: Vec<Case>,
    pub schema: Valid<Schema>,
    /// Every `@source` directive, as printed.
    pub sources: Vec<String>,
    /// tests/live.yaml's `effects:` entries that name an operation, the
    /// first one per operation.
    pub effects: Vec<Effect>,
    /// The selected operations' keys.
    pub selected: Vec<String>,
}

/// The value text of a literal: a String's own text, else its printed form.
fn literal_text(v: &ast::Value) -> Option<String> {
    match v {
        ast::Value::String(s) => Some(s.to_string()),
        ast::Value::Int(_)
        | ast::Value::Float(_)
        | ast::Value::Boolean(_)
        | ast::Value::Enum(_) => Some(v.to_string()),
        _ => None,
    }
}

/// Method, path and body of one `@connect`, from its `http:` argument.
pub fn wire_of_directive(d: &ast::Directive) -> Wire {
    let mut w = Wire {
        printed: d.to_string(),
        ..Wire::default()
    };
    let Some(http) = d
        .specified_argument_by_name("http")
        .and_then(|v| v.as_object())
    else {
        return w;
    };
    for (k, v) in http {
        let key = k.as_str();
        if matches!(key, "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD") {
            w.method = Some(key.to_string());
            w.path = v.as_str().map(str::to_string);
        } else if key == "body" {
            w.body = v.as_str().map(|b| {
                b.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        }
    }
    w
}

/// Where the schema supplies a default the document does not pass: the
/// argument itself, or a field of an input object it is given.
fn hidden(
    schema: &Schema,
    path: &str,
    ty: &str,
    has_default: bool,
    given: Option<&ast::Value>,
    out: &mut Vec<String>,
) {
    match given {
        None => {
            if has_default {
                out.push(path.to_string());
            }
        }
        Some(ast::Value::Object(fields)) => {
            if let Some(ExtendedType::InputObject(io)) = schema.types.get(ty) {
                for (name, f) in &io.fields {
                    hidden(
                        schema,
                        &format!("{}.{}", path, name),
                        f.ty.inner_named_type().as_str(),
                        f.default_value.is_some(),
                        fields
                            .iter()
                            .find(|(k, _)| k.as_str() == name.as_str())
                            .map(|(_, v)| &**v),
                        out,
                    );
                }
            }
        }
        Some(ast::Value::List(items)) => {
            for (i, x) in items.iter().enumerate() {
                hidden(schema, &format!("{}.{}", path, i), ty, false, Some(x), out);
            }
        }
        Some(_) => {}
    }
}

/// `method:path` of an operation key, the path's parameters blanked.
fn key_shape(key: &str) -> Option<(String, String)> {
    let (method, path) = key.split_once(':')?;
    Some((method.to_ascii_uppercase(), shape_of(path)))
}

/// The `effects:` entry whose operation a connector sends, by verb and path.
fn effect_of_wire<'a>(w: &Wire, effects: &'a [Effect]) -> Option<&'a Effect> {
    let method = w.method.as_deref()?.to_ascii_uppercase();
    let shape = shape_of(w.path.as_deref()?);
    effects
        .iter()
        .find(|e| key_shape(&e.operation).is_some_and(|(m, s)| m == method && s == shape))
}

/// The names this schema gives `@connect` and `@source`.
fn connect_names(schema: &Schema) -> (Vec<String>, Vec<String>) {
    (
        crate::cmd::live_draft::directive_names(schema, "connect", &["connect"]),
        crate::cmd::live_draft::directive_names(schema, "connect", &["source"]),
    )
}

/// `{…}` segments blanked, so a connector path and an inventory path compare.
fn shape_of(path: &str) -> String {
    let p = path.split('?').next().unwrap_or("").trim_end_matches('/');
    Regex::new(r"\{[^}]*\}")
        .unwrap()
        .replace_all(p, "{}")
        .to_string()
}

/// Why a connector reached below the root is a write, or `None`.
fn nested_write(w: &Wire, inventory: &Value) -> Option<String> {
    let method = w.method.as_deref()?;
    if !matches!(method, "GET" | "HEAD") {
        return Some(format!("it sends {}", method));
    }
    let shape = shape_of(w.path.as_deref().unwrap_or(""));
    let op = get_arr(inventory, "operations")
        .into_iter()
        .flatten()
        .find(|o| {
            get_str(o, "method").map(str::to_ascii_uppercase).as_deref() == Some(method)
                && get_str(o, "path").map(shape_of).as_deref() == Some(shape.as_str())
        })?;
    (get_str(op, "semantics") == Some("write")).then(|| {
        format!(
            "the inventory reads {} as a write",
            get_str(op, "key").unwrap_or("its operation")
        )
    })
}

/// Load the workspace (or, with `snap`, the copies taken by `snapshot`) and
/// classify every case of tests/live.yaml.
pub fn load(dir: &Path, snap: Option<&Path>) -> Result<Ctx, String> {
    let loaded = crate::cmd::lock::load(dir)?;
    let selection = loaded.selection.unwrap_or(Value::Null);
    let inventory = loaded.inventory.unwrap_or(Value::Object(Object::new()));
    let workspace = crate::yaml::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/workspace.yaml",
    )?)?;
    let prefix = get_str(&workspace, "field_prefix")
        .unwrap_or("")
        .to_string();
    let (sdl, live_file, docs_dir) = match snap {
        Some(s) => (
            std::fs::read_to_string(s.join("schema.graphql"))
                .map_err(|e| format!("the schema snapshot: {}", e))?,
            s.join("live.yaml"),
            s.join("live"),
        ),
        None => (
            loaded.sdl.clone(),
            dir.join("tests").join("live.yaml"),
            dir.join("tests").join("live"),
        ),
    };
    let live = if live_file.exists() {
        crate::yaml::parse_file(&live_file)?
    } else {
        Value::Null
    };
    let schema = match Schema::parse(&sdl, &loaded.schema_file) {
        Ok(s) => Valid::assume_valid(s),
        Err(e) => Valid::assume_valid(e.partial),
    };
    let (connect, source) = connect_names(&schema);
    let sources: Vec<String> = schema
        .schema_definition
        .directives
        .iter()
        .filter(|d| source.iter().any(|n| n == d.name.as_str()))
        .map(|d| d.to_string())
        .collect();
    let included: Vec<(String, Value)> = get_obj(&selection, "operations")
        .into_iter()
        .flatten()
        .filter(|(_, e)| truthy(get(e, "include")))
        .map(|(k, e)| (k.clone(), e.clone()))
        .collect();
    let field_to_op: Vec<(String, String, Value)> = included
        .iter()
        .filter_map(|(k, e)| {
            get(e, "graphql")
                .and_then(|g| get_str(g, "name"))
                .map(|n| (format!("{}_{}", prefix, n), k.clone(), e.clone()))
        })
        .collect();
    let selected: Vec<String> = included.iter().map(|(k, _)| k.clone()).collect();
    // Any entry that names an operation gates its cases, whatever else it
    // gets wrong: a malformed entry must never leave a case ungated.
    let mut effects: Vec<Effect> = Vec::new();
    // A block that is not a list, or an entry that names no operation,
    // gates every case: what it meant to gate cannot be known.
    let mut effects_unreadable =
        get(&live, "effects").is_some_and(|e| !e.is_null() && !e.is_array());
    for e in get_arr(&live, "effects").into_iter().flatten() {
        let Some(operation) = get_str(e, "operation")
            .map(str::trim)
            .filter(|o| !o.is_empty())
        else {
            effects_unreadable = true;
            continue;
        };
        if effects.iter().any(|x| x.operation == operation) {
            continue;
        }
        effects.push(Effect {
            operation: operation.to_string(),
            effect: get_str(e, "effect").unwrap_or("").trim().to_string(),
            what: get_str(e, "what").unwrap_or("").trim().to_string(),
        });
    }
    let connects_of = |dirs: &ast::DirectiveList| -> Vec<Wire> {
        dirs.iter()
            .filter(|d| connect.iter().any(|n| n == d.name.as_str()))
            .map(|d| wire_of_directive(d))
            .collect()
    };
    let type_connects = |ty: &str| -> Vec<Wire> {
        match schema.types.get(ty) {
            Some(ExtendedType::Object(o)) => o
                .directives
                .iter()
                .filter(|d| connect.iter().any(|n| n == d.name.as_str()))
                .map(|d| wire_of_directive(d))
                .collect(),
            _ => vec![],
        }
    };
    let mut cases = Vec::new();
    for c in get_arr(&live, "cases").into_iter().flatten() {
        let Some(name) = get_str(c, "name") else {
            continue;
        };
        let chains: Vec<(String, String, String)> = get_obj(c, "variables")
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                (
                    k.clone(),
                    get_str(v, "from").unwrap_or("").to_string(),
                    get_str(v, "path").unwrap_or("").to_string(),
                )
            })
            .collect();
        let mut case = Case {
            name: name.to_string(),
            safety: get_str(c, "safety").map(str::to_string),
            chains,
            variables: get(c, "variables").cloned().unwrap_or(Value::Null),
            write: false,
            reason: String::new(),
            operations: vec![],
            op_types: vec![],
            fields: vec![],
            nested_connects: vec![],
            defaults: vec![],
            canonical: None,
            missing: false,
            effect: None,
        };
        let rel = format!("tests/live/{}.graphql", name);
        let Ok(text) = std::fs::read_to_string(docs_dir.join(format!("{}.graphql", name))) else {
            case.missing = true;
            case.reason = format!("{} is missing", rel);
            cases.push(case);
            continue;
        };
        // A document that does not parse is sent as it always was: the
        // router refuses it, and the case fails.
        let Ok(doc) = ast::Document::parse(&text, &rel) else {
            cases.push(case);
            continue;
        };
        case.canonical = Some(doc.to_string().trim().to_string());
        let exec = match ExecutableDocument::parse(&schema, &text, &rel) {
            Ok(d) => d,
            Err(e) => e.partial,
        };
        let mut reasons: Vec<String> = Vec::new();
        for d in &doc.definitions {
            let ast::Definition::OperationDefinition(op) = d else {
                continue;
            };
            let ty = match op.operation_type {
                ast::OperationType::Query => "query",
                ast::OperationType::Mutation => "mutation",
                ast::OperationType::Subscription => "subscription",
            };
            case.op_types.push(ty.to_string());
            if ty != "query" {
                reasons.push(format!("its document is a {}", ty));
            }
            for v in &op.variables {
                if let Some(def) = &v.default_value {
                    case.defaults.push((v.name.to_string(), (**def).clone()));
                }
            }
            let root = if ty == "mutation" {
                "Mutation"
            } else {
                "Query"
            };
            let mut fields = Vec::new();
            ast_root_fields(&doc, &op.selection_set, &mut fields, &mut BTreeSet::new());
            for (fname, args) in fields {
                if fname.starts_with("__") {
                    continue;
                }
                let def = match schema.types.get(root) {
                    Some(ExtendedType::Object(o)) => o.fields.get(fname.as_str()),
                    _ => None,
                };
                let connects = def.map(|d| connects_of(&d.directives)).unwrap_or_default();
                let mut hidden_defaults = Vec::new();
                if let Some(d) = def {
                    for a in &d.arguments {
                        hidden(
                            &schema,
                            a.name.as_str(),
                            a.ty.inner_named_type().as_str(),
                            a.default_value.is_some(),
                            args.iter()
                                .find(|(n, _)| n == a.name.as_str())
                                .map(|(_, v)| v),
                            &mut hidden_defaults,
                        );
                    }
                }
                let takes = def
                    .map(|d| d.arguments.iter().map(|a| a.name.to_string()).collect())
                    .unwrap_or_default();
                match field_to_op.iter().find(|(field, _, _)| *field == fname) {
                    Some((field, key, entry)) => {
                        if !case.operations.contains(key) {
                            case.operations.push(key.clone());
                        }
                        if ty == "query" {
                            let test = crate::cmd::live_draft::read_test(
                                key, entry, &inventory, &sdl, field,
                            );
                            if let Some(r) = test.write {
                                reasons.push(format!("{}: {}", key, r));
                            } else if !connects.is_empty() {
                                // The drafter's last test: a connector whose
                                // verb cannot be read is not known to be a read.
                                let verb = connects[0].method.as_deref();
                                if verb != Some("GET")
                                    && !(test.confirmed_read && verb == Some(test.method.as_str()))
                                {
                                    reasons.push(format!(
                                        "{}: its connector's verb cannot be read, so it is not known to be a read",
                                        key
                                    ));
                                }
                            }
                        }
                    }
                    None if ty == "query" => {
                        for w in &connects {
                            if w.method.as_deref() != Some("GET") {
                                reasons.push(format!(
                                    "{}: its connector sends {}",
                                    fname,
                                    w.method.as_deref().unwrap_or("a verb that cannot be read")
                                ));
                            }
                        }
                    }
                    None => {}
                }
                case.fields.push(RootField {
                    name: fname,
                    args,
                    connects,
                    takes,
                    hidden_defaults,
                });
            }
        }
        // Every field below the root the selection reaches: a field-level
        // or type-level connector is a request of its own.
        let mut reached: Vec<Wire> = Vec::new();
        for op in exec.operations.iter() {
            let mut seen = BTreeSet::new();
            let mut below: Vec<(String, Vec<Wire>)> = Vec::new();
            for sel in &op.selection_set.selections {
                if let Selection::Field(f) = sel {
                    walk_below(
                        &exec,
                        &f.selection_set,
                        &connects_of,
                        &type_connects,
                        &mut below,
                        &mut seen,
                    );
                } else {
                    // Root-level fragments: their fields are root fields;
                    // walk what they select below.
                    let mut root_sets = Vec::new();
                    root_children(&exec, sel, &mut root_sets, &mut BTreeSet::new());
                    for s in root_sets {
                        walk_below(
                            &exec,
                            &s,
                            &connects_of,
                            &type_connects,
                            &mut below,
                            &mut seen,
                        );
                    }
                }
            }
            for (coord, wires) in below {
                if !case.nested_connects.contains(&coord) {
                    case.nested_connects.push(coord.clone());
                }
                reached.extend(wires.iter().cloned());
                for w in &wires {
                    if let Some(why) = nested_write(w, &inventory) {
                        reasons.push(format!(
                            "{} reaches {}, whose connector is a write ({})",
                            case.name, coord, why
                        ));
                    }
                }
            }
        }
        // An operation tests/live.yaml gives a side effect is never sent
        // as a read, whatever its verb.
        // By the selected operation, and by what each connector the case
        // reaches sends (a second field over the same request, or a
        // connector below the root).
        case.effect = case
            .operations
            .iter()
            .find_map(|k| effects.iter().find(|e| e.operation == *k))
            .or_else(|| {
                case.fields
                    .iter()
                    .flat_map(|f| f.connects.iter())
                    .chain(reached.iter())
                    .find_map(|w| effect_of_wire(w, &effects))
            })
            .cloned();
        if let Some(e) = &case.effect {
            reasons.push(format!(
                "tests/live.yaml declares a side effect for {}",
                e.operation
            ));
        }
        if effects_unreadable {
            reasons.push(
                "tests/live.yaml's effects: cannot be read, so no case is known to be free of a side effect"
                    .to_string(),
            );
        }
        if !reasons.is_empty() {
            case.write = true;
            case.reason = reasons.join("; ");
        }
        cases.push(case);
    }
    Ok(Ctx {
        sdl,
        live,
        cases,
        schema,
        sources,
        effects,
        selected,
    })
}

/// The root fields of an operation, through fragments, with their
/// arguments as written.
fn ast_root_fields(
    doc: &ast::Document,
    set: &[ast::Selection],
    out: &mut Vec<(String, Vec<(String, ast::Value)>)>,
    seen: &mut BTreeSet<String>,
) {
    for sel in set {
        match sel {
            ast::Selection::Field(f) => out.push((
                f.name.to_string(),
                f.arguments
                    .iter()
                    .map(|a| (a.name.to_string(), (*a.value).clone()))
                    .collect(),
            )),
            ast::Selection::InlineFragment(i) => ast_root_fields(doc, &i.selection_set, out, seen),
            ast::Selection::FragmentSpread(s) => {
                if seen.insert(s.fragment_name.to_string()) {
                    for d in &doc.definitions {
                        if let ast::Definition::FragmentDefinition(fr) = d {
                            if fr.name == s.fragment_name {
                                ast_root_fields(doc, &fr.selection_set, out, seen);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The selection sets below the root fields a root-level fragment holds.
fn root_children(
    exec: &ExecutableDocument,
    sel: &Selection,
    out: &mut Vec<SelectionSet>,
    seen: &mut BTreeSet<String>,
) {
    match sel {
        Selection::Field(f) => out.push(f.selection_set.clone()),
        Selection::InlineFragment(i) => {
            for s in &i.selection_set.selections {
                root_children(exec, s, out, seen);
            }
        }
        Selection::FragmentSpread(s) => {
            if seen.insert(s.fragment_name.to_string()) {
                if let Some(fr) = exec.fragments.get(&s.fragment_name) {
                    for x in &fr.selection_set.selections {
                        root_children(exec, x, out, seen);
                    }
                }
            }
        }
    }
}

fn walk_below(
    exec: &ExecutableDocument,
    set: &SelectionSet,
    connects_of: &dyn Fn(&ast::DirectiveList) -> Vec<Wire>,
    type_connects: &dyn Fn(&str) -> Vec<Wire>,
    out: &mut Vec<(String, Vec<Wire>)>,
    seen: &mut BTreeSet<String>,
) {
    for sel in &set.selections {
        match sel {
            Selection::Field(f) => {
                let mut wires = connects_of(&f.definition.directives);
                wires.extend(type_connects(f.definition.ty.inner_named_type().as_str()));
                if !wires.is_empty() {
                    out.push((format!("{}.{}", set.ty, f.name), wires));
                }
                walk_below(
                    exec,
                    &f.selection_set,
                    connects_of,
                    type_connects,
                    out,
                    seen,
                );
            }
            Selection::InlineFragment(i) => walk_below(
                exec,
                &i.selection_set,
                connects_of,
                type_connects,
                out,
                seen,
            ),
            Selection::FragmentSpread(s) => {
                if seen.insert(s.fragment_name.to_string()) {
                    if let Some(fr) = exec.fragments.get(&s.fragment_name) {
                        walk_below(
                            exec,
                            &fr.selection_set,
                            connects_of,
                            type_connects,
                            out,
                            seen,
                        );
                    }
                }
            }
        }
    }
}

fn classify_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &NONE_FLAGS);
    let dir = PathBuf::from(args.dir());
    let ctx = match load(&dir, None) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("live-writes: {}", e);
            return 1;
        }
    };
    for c in &ctx.cases {
        println!(
            "{}\t{}\t{}",
            c.name,
            if c.write { "write" } else { "read" },
            c.reason.replace(['\t', '\n'], " ")
        );
    }
    0
}

// ── the snapshot ─────────────────────────────────────────────────────────────

/// (workspace-relative source, snapshot-relative copy) for every file a
/// snapshot holds.
fn snapshot_files(dir: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let workspace = crate::yaml::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/workspace.yaml",
    )?)?;
    let schema_file = crate::reconcile::schema_file_of(&workspace)?;
    let mut out = vec![(PathBuf::from(&schema_file), "schema.graphql".to_string())];
    out.push((PathBuf::from("tests/live.yaml"), "live.yaml".to_string()));
    if let Ok(rd) = std::fs::read_dir(dir.join("tests/live")) {
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".graphql"))
            .collect();
        names.sort();
        for n in names {
            out.push((PathBuf::from("tests/live").join(&n), format!("live/{}", n)));
        }
    }
    Ok(out)
}

/// A regular file's bytes, a symbolic link refused; `None` when absent.
fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err(format!("{} is a symbolic link", path.display()))
        }
        Ok(m) if !m.is_file() => Err(format!("{} is not a regular file", path.display())),
        Ok(_) => std::fs::read(path)
            .map(Some)
            .map_err(|e| format!("{}: {}", path.display(), e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

fn snapshot_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &SNAPSHOT_FLAGS);
    let dir = PathBuf::from(args.dir());
    let Some(out) = args.get("out").map(PathBuf::from) else {
        eprintln!("live-writes: snapshot needs --out DIR");
        return 1;
    };
    let run = || -> Result<(), String> {
        std::fs::create_dir_all(out.join("live")).map_err(|e| e.to_string())?;
        for (src, dst) in snapshot_files(&dir)? {
            if let Some(bytes) = read_regular(&dir.join(&src))? {
                std::fs::write(out.join(dst), bytes).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("live-writes: snapshot: {}", e);
            1
        }
    }
}

fn snapshot_check_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &PLAN_FLAGS);
    let dir = PathBuf::from(args.dir());
    let Some(snap) = args.get("snapshot").map(PathBuf::from) else {
        eprintln!("live-writes: snapshot-check needs --snapshot DIR");
        return 1;
    };
    let files = match snapshot_files(&dir) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("live-writes: {}", e);
            return 1;
        }
    };
    for (src, dst) in files {
        let now = read_regular(&dir.join(&src)).unwrap_or(None);
        let then = std::fs::read(snap.join(&dst)).ok();
        if now != then {
            println!(
                "live: writes refused: write-plan-changed — {} changed while the run was prepared, so the plan that was checked is not the one that would be sent; nothing was sent",
                src.display()
            );
            return 1;
        }
    }
    0
}

// ── the contract ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Violation {
    /// The lint rule that reports it.
    pub rule: &'static str,
    pub case: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Lifecycle {
    pub name: String,
    pub create: String,
    pub id: String,
    pub steps: Vec<String>,
    pub cleanup: Option<String>,
    pub residue: Option<String>,
    /// The create is expected to be refused: why nothing is created.
    pub refused: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Contract {
    /// tests/live.yaml has a `writes:` block.
    pub declared: bool,
    pub kind: Option<String>,
    pub identity: Option<(String, String)>,
    pub scope: Vec<(String, String)>,
    pub max_writes: u64,
    pub lifecycles: Vec<Lifecycle>,
    pub violations: Vec<Violation>,
}

/// Why a write is not one part (i) may send: a body that is a top-level
/// array, or a path with a bulk or batch segment.
fn unclassified(wire: &Wire) -> Option<String> {
    if let Some(b) = &wire.body {
        let t = b.trim_start();
        if t.starts_with('[') || t.starts_with("$([") {
            return Some(
                "its connector's body is a top-level array (one request, many records)".to_string(),
            );
        }
    }
    if let Some(p) = &wire.path {
        for seg in p.split('/') {
            let s = seg.to_ascii_lowercase();
            if !s.starts_with('{') && (s.contains("bulk") || s.contains("batch")) {
                return Some(format!("its path {} has a bulk or batch segment", p));
            }
        }
    }
    None
}

/// Every argument a path template fills, in order.
fn path_arguments(path: &str) -> Vec<String> {
    Regex::new(r"\{\s*\$args\.([A-Za-z_][A-Za-z0-9_]*)")
        .unwrap()
        .captures_iter(path)
        .map(|m| m[1].to_string())
        .collect()
}

/// The path's last segment is a parameter: it addresses an existing record.
fn ends_in_parameter(path: &str) -> bool {
    let p = path.split('?').next().unwrap_or("").trim_end_matches('/');
    p.rsplit('/')
        .next()
        .is_some_and(|s| s.trim_start().starts_with('{'))
}

fn norm_path(p: &str) -> String {
    p.chars().filter(|c| !c.is_whitespace()).collect()
}

fn strings_of(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        _ => vec![],
    }
}

fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Every place `name` is given a value inside `v`, at any depth of input
/// objects and lists.
fn object_fields<'a>(v: &'a ast::Value, name: &str, out: &mut Vec<&'a ast::Value>) {
    match v {
        ast::Value::Object(fields) => {
            for (k, x) in fields {
                if k.as_str() == name {
                    out.push(x);
                }
                object_fields(x, name, out);
            }
        }
        ast::Value::List(items) => {
            for x in items {
                object_fields(x, name, out);
            }
        }
        _ => {}
    }
}

/// Every literal and every variable an argument value holds, by path:
/// `owner`, `input.body`, `ids.0`. A literal is the value as GraphQL writes
/// it (`"text"`, `1`, `true`, `null`, `ENUM`); an empty object or list is
/// `{}` or `[]`.
fn leaves(
    path: &str,
    v: &ast::Value,
    literals: &mut Vec<(String, String)>,
    variables: &mut Vec<(String, String)>,
) {
    match v {
        ast::Value::Variable(n) => variables.push((path.to_string(), n.to_string())),
        ast::Value::Object(fields) if fields.is_empty() => {
            literals.push((path.to_string(), "{}".to_string()))
        }
        ast::Value::List(items) if items.is_empty() => {
            literals.push((path.to_string(), "[]".to_string()))
        }
        ast::Value::Object(fields) => {
            for (k, x) in fields {
                leaves(&format!("{}.{}", path, k), x, literals, variables);
            }
        }
        ast::Value::List(items) => {
            for (i, x) in items.iter().enumerate() {
                leaves(&format!("{}.{}", path, i), x, literals, variables);
            }
        }
        // As GraphQL writes it, so "1" and 1, "null" and null stay apart.
        other => literals.push((path.to_string(), other.to_string())),
    }
}

/// (literals, variables) of every argument a case's root fields are given.
pub fn argument_leaves(case: &Case) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let mut literals = Vec::new();
    let mut variables = Vec::new();
    for f in case.fields.iter().filter(|f| !f.name.starts_with("__")) {
        for (a, x) in &f.args {
            leaves(a, x, &mut literals, &mut variables);
        }
    }
    literals.sort();
    literals.dedup();
    (literals, variables)
}

/// Where `case` breaks `writes.scope`: wherever it gives a scope argument a
/// value (an argument, an input-object field at any depth), it is the
/// declared literal; a variable never supplies one, nor a variable's
/// default. A create must give each.
fn scope_problems(case: &Case, scope: &[(String, String)], is_create: bool) -> Vec<String> {
    let name = &case.name;
    let mut out = Vec::new();
    for (arg, value) in scope {
        let mut given: Vec<ast::Value> = Vec::new();
        let mut takes = false;
        for f in case.fields.iter().filter(|f| !f.name.starts_with("__")) {
            takes |= f.takes.iter().any(|t| t == arg);
            for (a, x) in &f.args {
                if a == arg {
                    given.push(x.clone());
                }
                let mut inner = Vec::new();
                object_fields(x, arg, &mut inner);
                given.extend(inner.into_iter().cloned());
            }
        }
        for (var, def) in &case.defaults {
            let mut inner = Vec::new();
            object_fields(def, arg, &mut inner);
            if !inner.is_empty() {
                out.push(format!("{} gives {} a value in the default of ${}; writes.scope pins it to the literal {:?} in the document", name, arg, var, value));
            }
        }
        for g in &given {
            if literal_text(g).as_deref() != Some(value.as_str()) {
                out.push(format!(
                    "{} sends {} as {}; writes.scope pins it to the literal {:?}",
                    name,
                    arg,
                    shown(g),
                    value
                ));
            }
        }
        if given.is_empty() && is_create {
            out.push(format!(
                "create {} sends no {} as a literal, so writes.scope cannot pin where it writes",
                name, arg
            ));
        } else if given.is_empty() && takes {
            out.push(format!(
                "{} takes {} but does not send it; writes.scope pins it to the literal {:?}",
                name, arg, value
            ));
        }
    }
    out
}

fn shown(v: &ast::Value) -> String {
    match v {
        ast::Value::Variable(n) => format!("${}", n),
        other => match literal_text(other) {
            Some(t) => format!("{:?}", t),
            None => other.to_string(),
        },
    }
}

impl Ctx {
    pub fn case(&self, name: &str) -> Option<&Case> {
        self.cases.iter().find(|c| c.name == name)
    }
    fn index(&self, name: &str) -> Option<usize> {
        self.cases.iter().position(|c| c.name == name)
    }
    pub fn wires(&self, case: &Case) -> Vec<(String, Wire)> {
        case.fields
            .iter()
            .flat_map(|f| f.connects.iter().map(move |w| (f.name.clone(), w.clone())))
            .collect()
    }

    /// The `writes:` and `lifecycles:` blocks, checked.
    pub fn contract(&self) -> Contract {
        let mut v: Vec<Violation> = Vec::new();
        let mut push = |rule: &'static str, case: Option<&str>, message: String| {
            v.push(Violation {
                rule,
                case: case.map(str::to_string),
                message,
            })
        };
        let writes = get(&self.live, "writes");
        let declared = writes.is_some_and(|w| !w.is_null());
        let mut kind = None;
        let mut identity = None;
        let mut scope = Vec::new();
        let mut max_writes = DEFAULT_MAX_WRITES;
        if let Some(w) = writes.filter(|w| !w.is_null()) {
            if !w.is_object() {
                push(
                    "live-writes-malformed",
                    None,
                    "writes: is not a mapping".to_string(),
                );
            }
            match get_str(w, "target") {
                Some(t @ ("sandbox" | "scratch")) => kind = Some(t.to_string()),
                Some(t) => push(
                    "live-writes-malformed",
                    None,
                    format!("writes.target is {:?}; it is sandbox or scratch", t),
                ),
                None => push(
                    "live-writes-malformed",
                    None,
                    "writes: names no target (sandbox or scratch)".to_string(),
                ),
            }
            if let Some(i) = get(w, "identity").filter(|i| !i.is_null()) {
                match (get_str(i, "from"), get_str(i, "path")) {
                    (Some(f), Some(p)) if !f.trim().is_empty() && !p.trim().is_empty() => {
                        match self.case(f) {
                            None => push(
                                "live-lifecycle-unknown-case",
                                Some(f),
                                format!("writes.identity.from names {}, which is not a case of tests/live.yaml", f),
                            ),
                            Some(c) if c.write || c.missing => push(
                                "live-writes-identity",
                                Some(f),
                                format!(
                                    "writes.identity.from names {}, which is not a read case: the identity is read before anything is written",
                                    f
                                ),
                            ),
                            Some(_) => {}
                        }
                        identity = Some((f.to_string(), p.to_string()));
                    }
                    _ => push(
                        "live-writes-malformed",
                        None,
                        "writes.identity needs from: (a read case) and path: (a jq path into its response)".to_string(),
                    ),
                }
            }
            for s in get_arr(w, "scope").into_iter().flatten() {
                match (
                    get_str(s, "argument"),
                    get(s, "value").and_then(scalar_text),
                ) {
                    (Some(a), Some(val)) if !a.trim().is_empty() => {
                        scope.push((a.to_string(), val))
                    }
                    _ => push(
                        "live-writes-malformed",
                        None,
                        "each writes.scope entry names an argument: and a scalar value:"
                            .to_string(),
                    ),
                }
            }
            if let Some(m) = get(w, "max_writes") {
                match m.as_u64() {
                    Some(n) if n > 0 => max_writes = n,
                    _ => push(
                        "live-writes-malformed",
                        None,
                        format!("writes.max_writes is {}; it is a positive whole number", m),
                    ),
                }
            }
            if kind.as_deref() == Some("scratch") && scope.is_empty() {
                push(
                    "live-writes-scope-missing",
                    None,
                    "writes.target is scratch, so writes.scope must pin the container every create writes into (argument and value)".to_string(),
                );
            }
        }

        // Lifecycles.
        let mut lifecycles: Vec<Lifecycle> = Vec::new();
        let raw = get(&self.live, "lifecycles").filter(|l| !l.is_null());
        if raw.is_some() && !declared {
            push(
                "live-writes-malformed",
                None,
                "lifecycles: needs a writes: block that declares the target".to_string(),
            );
        }
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (i, l) in get_arr(&self.live, "lifecycles")
            .into_iter()
            .flatten()
            .enumerate()
        {
            let name = get_str(l, "name").unwrap_or("").trim().to_string();
            let create = get_str(l, "create").unwrap_or("").trim().to_string();
            let id = get_str(l, "id").unwrap_or("").trim().to_string();
            let label = if name.is_empty() {
                format!("#{}", i + 1)
            } else {
                name.clone()
            };
            if name.is_empty() || create.is_empty() || id.is_empty() {
                push(
                    "live-writes-malformed",
                    None,
                    format!("lifecycle {} needs name:, create: and id: (a jq path into the create's response)", label),
                );
                continue;
            }
            if !names.insert(name.clone()) {
                push(
                    "live-writes-malformed",
                    None,
                    format!("two lifecycles are named {}", name),
                );
            }
            let cleanup = get_str(l, "cleanup")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let residue = get_str(l, "residue")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let refused = get_str(l, "refused")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let endings = [cleanup.is_some(), residue.is_some(), refused.is_some()]
                .iter()
                .filter(|x| **x)
                .count();
            if endings != 1 {
                push(
                    "live-lifecycle-teardown",
                    None,
                    format!(
                        "lifecycle {} names {} of cleanup: (the case that removes what it created), residue: (what stays, and why) and refused: (why the create creates nothing); it names exactly one",
                        name,
                        if endings == 0 { "none".to_string() } else { format!("{}", endings) }
                    ),
                );
            }
            let steps = strings_of(get(l, "steps"));
            if refused.is_some() {
                if !steps.is_empty() {
                    push(
                        "live-lifecycle-refused",
                        None,
                        format!("lifecycle {} expects its create to be refused, so it has no steps: nothing exists for them to touch", name),
                    );
                }
                let has_require = get_arr(&self.live, "cases")
                    .into_iter()
                    .flatten()
                    .find(|c| get_str(c, "name") == Some(create.as_str()))
                    .and_then(|c| get_str(c, "require"))
                    .is_some_and(|r| !r.trim().is_empty());
                if !has_require {
                    push(
                        "live-lifecycle-refused",
                        Some(&create),
                        format!("lifecycle {} expects {} to be refused, so {} needs a require: that holds only for the refusal", name, create, create),
                    );
                }
            }
            lifecycles.push(Lifecycle {
                name,
                create,
                id,
                steps,
                cleanup,
                residue,
                refused,
            });
        }

        // Membership: every case named exists, a case belongs to one
        // lifecycle once, and every write belongs to one.
        let mut member: Vec<(String, String)> = Vec::new();
        for l in &lifecycles {
            let roles = std::iter::once(&l.create)
                .chain(l.steps.iter())
                .chain(l.cleanup.iter());
            for c in roles {
                if self.case(c).is_none() {
                    push(
                        "live-lifecycle-unknown-case",
                        Some(c),
                        format!(
                            "lifecycle {} names {}, which is not a case of tests/live.yaml",
                            l.name, c
                        ),
                    );
                    continue;
                }
                if let Some((_, other)) = member.iter().find(|(m, _)| m == c) {
                    push(
                        "live-lifecycle-overlap",
                        Some(c),
                        if *other == l.name {
                            format!("{} has two roles in lifecycle {}; a case is the create, a step or the cleanup, once", c, l.name)
                        } else {
                            format!(
                                "{} is in lifecycles {} and {}; a case belongs to one lifecycle",
                                c, other, l.name
                            )
                        },
                    );
                    continue;
                }
                member.push((c.clone(), l.name.clone()));
            }
        }
        for c in self.cases.iter().filter(|c| c.write) {
            // A case with a declared side effect may stand alone.
            if !member.iter().any(|(m, _)| *m == c.name) && c.effect.is_none() {
                push(
                    "live-write-no-lifecycle",
                    Some(&c.name),
                    format!(
                        "{} is a write ({}) and belongs to no lifecycle, so live.sh --writes refuses to send it: give it a lifecycle (create, steps, cleanup or residue), or replace it with an exclusion",
                        c.name, c.reason
                    ),
                );
            }
        }

        // Per lifecycle: roles, order, chains, scope, shape.
        for l in &lifecycles {
            let Some(create) = self.case(&l.create) else {
                continue;
            };
            let create_at = self.index(&l.create).unwrap_or(0);
            if !create.write {
                push(
                    "live-lifecycle-role",
                    Some(&l.create),
                    format!("lifecycle {}'s create {} is a read: a lifecycle starts from what a write creates", l.name, l.create),
                );
            }
            // The create creates: POST, or GET/PUT on a path that does not
            // end in a parameter; never PATCH or DELETE, never a path that
            // addresses an existing record.
            for (field, w) in self.wires(create) {
                let method = w.method.as_deref().unwrap_or("(unread)");
                let path = w.path.as_deref().unwrap_or("");
                let why = if matches!(method, "PATCH" | "DELETE") {
                    Some(format!(
                        "sends {}, which changes or removes a record and creates none",
                        method
                    ))
                } else if ends_in_parameter(path) {
                    Some(format!(
                        "sends {} {}, whose last segment addresses an existing record",
                        method, path
                    ))
                } else if !matches!(method, "POST" | "GET" | "PUT") {
                    Some(format!(
                        "sends {}, which is not a verb that creates",
                        method
                    ))
                } else {
                    None
                };
                if let Some(why) = why {
                    push(
                        "live-lifecycle-role",
                        Some(&l.create),
                        format!(
                            "lifecycle {}'s create {} ({}) {}",
                            l.name, l.create, field, why
                        ),
                    );
                }
            }
            if let Some(c) = l.cleanup.as_deref().and_then(|c| self.case(c)) {
                if !c.write {
                    push(
                        "live-lifecycle-role",
                        Some(&c.name),
                        format!(
                            "lifecycle {}'s cleanup {} is a read: it removes nothing",
                            l.name, c.name
                        ),
                    );
                }
            }
            let create_literal = |arg: &str| -> Option<String> {
                create
                    .fields
                    .iter()
                    .flat_map(|f| f.args.iter())
                    .find(|(a, _)| a == arg)
                    .and_then(|(_, v)| literal_text(v))
            };
            let mut chained: Vec<&str> = vec![l.create.as_str()];
            let followers: Vec<(&String, &str)> = l
                .steps
                .iter()
                .map(|s| (s, "step"))
                .chain(l.cleanup.iter().map(|c| (c, "cleanup")))
                .collect();
            for (name, role) in followers {
                let Some(case) = self.case(name) else {
                    continue;
                };
                if self.index(name).unwrap_or(0) <= create_at {
                    push(
                        "live-lifecycle-order",
                        Some(name),
                        format!("{} ({} of {}) is listed before its create {} in cases:; it runs after it", name, role, l.name, l.create),
                    );
                }
                // Every path parameter: chained from the create (the last
                // one, the id, at the lifecycle's id path) or from a step
                // chained from it, or the very literal the create passes.
                let wires = self.wires(case);
                if !wires.iter().any(|(_, w)| {
                    w.path
                        .as_deref()
                        .is_some_and(|p| !path_arguments(p).is_empty())
                }) {
                    push(
                        "live-lifecycle-id-unchained",
                        Some(name),
                        format!(
                            "{} ({} of {}) has no id in its connector's path, so what it touches cannot be shown to be what {} created",
                            name, role, l.name, l.create
                        ),
                    );
                }
                for (field, w) in &wires {
                    let params = path_arguments(w.path.as_deref().unwrap_or(""));
                    for (i, arg) in params.iter().enumerate() {
                        let is_id = i + 1 == params.len();
                        let given = case
                            .fields
                            .iter()
                            .find(|f| f.name == *field)
                            .and_then(|f| f.args.iter().find(|(a, _)| a == arg))
                            .map(|(_, v)| v.clone());
                        let problem = match given {
                            None => Some(format!("passes no {}", arg)),
                            Some(ast::Value::Variable(var)) => {
                                let var = var.to_string();
                                match case.chains.iter().find(|(v, _, _)| *v == var) {
                                    None => Some(format!("passes {} as ${}, which no variables: entry chains", arg, var)),
                                    Some((_, from, path)) => {
                                        if *from == l.create {
                                            (is_id && norm_path(path) != norm_path(&l.id)).then(|| {
                                                format!("reads {} from {} at {}, not at the lifecycle's id {}", arg, from, path, l.id)
                                            })
                                        } else if role == "step" && chained.contains(&from.as_str()) {
                                            None
                                        } else {
                                            Some(format!(
                                                "reads {} from {}, which is not {}'s create {}{}: a lifecycle touches only what its create made",
                                                arg,
                                                from,
                                                l.name,
                                                l.create,
                                                if role == "step" { " or a step chained from it" } else { "" }
                                            ))
                                        }
                                    }
                                }
                            }
                            Some(lit) => match (literal_text(&lit), create_literal(arg)) {
                                (Some(a), Some(b)) if a == b && !is_id => None,
                                (Some(a), Some(b)) if a == b => Some(format!(
                                    "passes its id {} as the literal {:?}, not from {}",
                                    arg, a, l.create
                                )),
                                (Some(a), Some(b)) => Some(format!(
                                    "passes {} as the literal {:?}, but {} passes {:?}: it would address another parent",
                                    arg, a, l.create, b
                                )),
                                (Some(a), None) => Some(format!(
                                    "passes {} as the literal {:?}, not from {}",
                                    arg, a, l.create
                                )),
                                (None, _) => Some(format!("passes {} as {}, not from {}", arg, lit, l.create)),
                            },
                        };
                        if let Some(p) = problem {
                            push(
                                "live-lifecycle-id-unchained",
                                Some(name),
                                format!("{} ({} of {}) {}", name, role, l.name, p),
                            );
                        }
                    }
                }
                if role == "cleanup" {
                    for (var, from, _) in &case.chains {
                        if *from != l.create {
                            push(
                                "live-lifecycle-cleanup-chain",
                                Some(name),
                                format!(
                                    "cleanup {} takes ${} from {}; a cleanup's variables come from the create {} alone, so the ledger can hold them before the next case runs",
                                    name, var, from, l.create
                                ),
                            );
                        }
                    }
                }
                chained.push(name);
            }
            // Scope, for every case of the lifecycle.
            let members = std::iter::once(&l.create)
                .chain(l.steps.iter())
                .chain(l.cleanup.iter());
            for name in members {
                let Some(case) = self.case(name) else {
                    continue;
                };
                for m in scope_problems(case, &scope, *name == l.create) {
                    push("live-lifecycle-scope-mismatch", Some(name), m);
                }
            }
        }

        // Side effects: the `effects:` block, and every case it gates.
        let raw_effects = get(&self.live, "effects").filter(|e| !e.is_null());
        if let Some(raw) = raw_effects {
            if !declared {
                push(
                    "live-writes-malformed",
                    None,
                    "effects: needs a writes: block that declares the target".to_string(),
                );
            }
            if !raw.is_array() {
                push(
                    "live-effects-malformed",
                    None,
                    "effects: is not a list of {operation, effect, what} entries".to_string(),
                );
            }
        }
        let mut effect_ops: BTreeSet<String> = BTreeSet::new();
        for (i, e) in get_arr(&self.live, "effects")
            .into_iter()
            .flatten()
            .enumerate()
        {
            let operation = get_str(e, "operation").unwrap_or("").trim();
            let label = if operation.is_empty() {
                format!("#{}", i + 1)
            } else {
                operation.to_string()
            };
            if operation.is_empty() {
                push(
                    "live-effects-malformed",
                    None,
                    format!(
                        "effects entry {} names no operation: (a selected operation)",
                        label
                    ),
                );
                continue;
            }
            if !effect_ops.insert(operation.to_string()) {
                push(
                    "live-effects-malformed",
                    None,
                    format!(
                        "two effects entries name {}; an operation has one",
                        operation
                    ),
                );
            }
            match get_str(e, "effect").map(str::trim) {
                Some(k) if crate::decisions::EFFECT_KINDS.contains(&k) => {}
                other => push(
                    "live-effects-malformed",
                    None,
                    format!(
                        "effects entry {} has effect {}; it is external (someone outside the run sees it), irreversible (it cannot be undone) or residue (it leaves something the run cannot remove)",
                        label,
                        other.map_or("none".to_string(), |k| format!("{:?}", k))
                    ),
                ),
            }
            if get_str(e, "what").is_none_or(|w| w.trim().is_empty()) {
                push(
                    "live-effects-malformed",
                    None,
                    format!("effects entry {} gives no what: (one sentence a person reads before agreeing: what happens, and to whom)", label),
                );
            }
            if !self.selected.iter().any(|k| k == operation) {
                push(
                    "live-effect-unknown-operation",
                    None,
                    format!(
                        "effects entry {} names no selected operation, so it gates no case",
                        label
                    ),
                );
            }
        }
        // What an effect case may chain from: the id of something this run
        // made (a lifecycle's create, at its id path), or the identity the
        // target names. Any other path into an answer is a value the run
        // picked for itself.
        let sources: Vec<(&String, &String)> =
            lifecycles.iter().map(|l| (&l.create, &l.id)).collect();
        for c in self.cases.iter().filter(|c| c.effect.is_some()) {
            for (var, _) in &c.defaults {
                push(
                    "live-effect-argument",
                    Some(&c.name),
                    format!(
                        "{} gives ${} a default; a case with a side effect writes each literal in the document, where the plan and the user's decision name it",
                        c.name, var
                    ),
                );
            }
            for f in &c.fields {
                for path in &f.hidden_defaults {
                    push(
                        "live-effect-argument",
                        Some(&c.name),
                        format!(
                            "{} (side effect) does not pass {}, which the schema gives a default: the request would carry a value the document does not show; pass it as a literal",
                            c.name, path
                        ),
                    );
                }
            }
            let (_, variables) = argument_leaves(c);
            for (path, var) in variables {
                let problem = match c.chains.iter().find(|(v, _, _)| *v == var) {
                    None => Some(format!(
                        "passes {} as ${}, which no variables: entry chains",
                        path, var
                    )),
                    Some((_, from, at))
                        if sources
                            .iter()
                            .any(|(c, id)| *c == from && norm_path(id) == norm_path(at)) =>
                    {
                        None
                    }
                    Some((_, from, at)) => match &identity {
                        Some((case, id_path))
                            if case == from && norm_path(at) == norm_path(id_path) =>
                        {
                            None
                        }
                        _ => Some(format!(
                            "reads {} from {} at {}, which is neither a lifecycle's create at its id path nor the identity writes.identity reads: a side effect is sent with literals the user's decision names, with the id of what this run created, or to the declared identity",
                            path, from, at
                        )),
                    },
                };
                if let Some(p) = problem {
                    push(
                        "live-effect-argument",
                        Some(&c.name),
                        format!("{} (side effect) {}", c.name, p),
                    );
                }
            }
            // Outside a lifecycle, the scope pins still hold.
            if !member.iter().any(|(m, _)| *m == c.name) {
                for m in scope_problems(c, &scope, false) {
                    push("live-lifecycle-scope-mismatch", Some(&c.name), m);
                }
            }
        }

        // Every write: one operation with one root field, a shape part (i)
        // can classify, a relative URL, no connector below the root, and
        // the total under max_writes.
        let mut count = 0u64;
        for c in self.cases.iter().filter(|c| c.write) {
            if !member.iter().any(|(m, _)| *m == c.name) && c.effect.is_none() {
                continue;
            }
            count += 1;
            let fields = c
                .fields
                .iter()
                .filter(|f| !f.name.starts_with("__"))
                .count();
            if c.op_types.len() != 1 || fields != 1 {
                push(
                    "live-write-shape",
                    Some(&c.name),
                    format!(
                        "{} sends {} operation(s) with {} root field(s); a write case is one operation with one root field, so one case is one request",
                        c.name,
                        c.op_types.len(),
                        fields
                    ),
                );
            }
            for coord in &c.nested_connects {
                push(
                    "live-write-nested-connect",
                    Some(&c.name),
                    format!(
                        "{} selects {}, which has a connector of its own: a write case selects only what its own connector maps, so it sends one request",
                        c.name, coord
                    ),
                );
            }
            for (field, w) in self.wires(c) {
                // A declared side effect is the classification such a
                // write waits for.
                if let Some(why) = unclassified(&w).filter(|_| c.effect.is_none()) {
                    push(
                        "live-write-unclassified",
                        Some(&c.name),
                        format!(
                            "{} ({}): {}; it is not sent until an effects: entry for its operation says what it does",
                            c.name, field, why
                        ),
                    );
                }
                let p = w
                    .path
                    .as_deref()
                    .unwrap_or("")
                    .trim_start()
                    .to_ascii_lowercase();
                if p.starts_with("http://") || p.starts_with("https://") || p.starts_with("//") {
                    push(
                        "live-write-absolute-url",
                        Some(&c.name),
                        format!(
                            "{} ({}) sends to the absolute URL {}, which the target's host check does not cover",
                            c.name,
                            field,
                            w.path.as_deref().unwrap_or("")
                        ),
                    );
                }
            }
        }
        if count > max_writes {
            push(
                "live-writes-over-limit",
                None,
                format!(
                    "{} write case(s) are in lifecycles or have a declared side effect, more than writes.max_writes ({})",
                    count, max_writes
                ),
            );
        }
        Contract {
            declared,
            kind,
            identity,
            scope,
            max_writes,
            lifecycles,
            violations: v,
        }
    }
}

/// `safety:` against the computed class: (case, label, class, reason) for
/// each case whose label says otherwise. `write` and `write-safe` are the
/// write labels.
pub fn safety_mismatches(ctx: &Ctx) -> Vec<(String, String, bool, String)> {
    ctx.cases
        .iter()
        .filter(|c| !c.missing && c.canonical.is_some())
        .filter_map(|c| {
            let label = c.safety.clone().unwrap_or_else(|| "read".to_string());
            let says_write = matches!(label.as_str(), "write" | "write-safe");
            (says_write != c.write).then(|| (c.name.clone(), label, c.write, c.reason.clone()))
        })
        .collect()
}

// ── the target ───────────────────────────────────────────────────────────────

pub enum TargetLookup {
    Found(String, WriteTarget),
    Undeclared(String),
}

fn consent(dir: &Path) -> Result<crate::decisions::WriteConsent, String> {
    let doc = match crate::decisions::load_present(dir, None)? {
        Some(d) => d,
        None => crate::decisions::empty(),
    };
    Ok(crate::decisions::write_consent(&doc))
}

/// The target decision: the one user-approved write target, or why there
/// is none to use.
pub fn target_decision(dir: &Path) -> Result<TargetLookup, String> {
    let consent = consent(dir)?;
    let ignored: Vec<String> = consent
        .ignored
        .iter()
        .map(|(id, why)| format!("{} does not count: {}", id, why))
        .collect();
    let mut distinct: Vec<&(String, WriteTarget)> = Vec::new();
    for t in &consent.targets {
        if !distinct.iter().any(|x| x.1 == t.1) {
            distinct.push(t);
        }
    }
    match distinct.len() {
        1 => Ok(TargetLookup::Found(distinct[0].0.clone(), distinct[0].1.clone())),
        0 => Ok(TargetLookup::Undeclared(format!(
            "no decision the user resolved with approve records a write target{}; record one (graphos-factory-core decisions add --title … --write-target 'kind|host|identity:VALUE', or 'kind|host|host-only') and have the user resolve it (decisions resolve --chosen approve --by user, or the panel)",
            if ignored.is_empty() { String::new() } else { format!(" ({})", ignored.join("; ")) }
        ))),
        _ => Ok(TargetLookup::Undeclared(format!(
            "decisions {} approved by the user record different write targets; supersede all but one",
            distinct.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

fn target_value(t: &WriteTarget) -> Value {
    let mut m = Object::new();
    m.insert("kind".into(), Value::from(t.kind.as_str()));
    m.insert("host".into(), Value::from(t.host.as_str()));
    match &t.identity {
        Some(v) => m.insert("identity".into(), Value::from(v.as_str())),
        None => m.insert("host_only".into(), Value::Bool(true)),
    };
    Value::Object(m)
}

/// `host[:port]` of a URL, lower-cased.
pub fn host_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    Some(match u.port() {
        Some(p) => format!("{}:{}", host, p),
        None => host,
    })
}

/// `s` as one word of a POSIX shell command.
fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:=@%+,".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

// ── canonical JSON and the hash ──────────────────────────────────────────────

/// `v` with object keys sorted at every level, printed without whitespace.
pub fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::from(k.as_str()), canonical(&m[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

// ── plan ─────────────────────────────────────────────────────────────────────

fn plan_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &PLAN_FLAGS);
    let dir = PathBuf::from(args.dir());
    let snap = args.get("snapshot").map(PathBuf::from);
    match plan(&dir, snap.as_deref()) {
        Ok(v) => {
            print!("{}", crate::json::pretty(&v));
            0
        }
        Err(e) => {
            eprintln!("live-writes: {}", e);
            1
        }
    }
}

/// The plan JSON `live.sh` reads.
pub fn plan(dir: &Path, snap: Option<&Path>) -> Result<Value, String> {
    let ctx = load(dir, snap)?;
    let contract = ctx.contract();
    let lookup = target_decision(dir)?;
    let base_url = crate::cmd::samples::real_base(dir)
        .map(|(_, u)| u)
        .unwrap_or_default();
    let mut lc_of: Vec<(String, String, &'static str)> = Vec::new();
    for l in &contract.lifecycles {
        lc_of.push((l.create.clone(), l.name.clone(), "create"));
        for s in &l.steps {
            lc_of.push((s.clone(), l.name.clone(), "step"));
        }
        if let Some(c) = &l.cleanup {
            lc_of.push((c.clone(), l.name.clone(), "cleanup"));
        }
    }
    let role_of = |name: &str| {
        lc_of
            .iter()
            .find(|(c, _, _)| c == name)
            .map(|(_, l, r)| (l.clone(), *r))
    };
    // Run order: creates and steps as the file lists them, then each
    // cleanup in reverse creation order.
    let mut order: Vec<&Case> = ctx
        .cases
        .iter()
        .filter(|c| {
            c.write
                && match role_of(&c.name) {
                    Some((_, r)) => r != "cleanup",
                    // Outside a lifecycle, only a declared side effect.
                    None => c.effect.is_some(),
                }
        })
        .collect();
    let mut cleanups: Vec<(usize, &Case)> = contract
        .lifecycles
        .iter()
        .filter_map(|l| {
            let at = ctx.index(&l.create)?;
            let c = ctx.case(l.cleanup.as_deref()?)?;
            c.write.then_some((at, c))
        })
        .collect();
    cleanups.sort_by(|a, b| b.0.cmp(&a.0));
    order.extend(cleanups.into_iter().map(|(_, c)| c));

    // Side effects: each case that has one, the literals it is sent with,
    // and the decision that permits exactly those.
    let consent = consent(dir)?;
    let mut effect_rows: Vec<(String, Value, Vec<String>)> = Vec::new();
    for c in ctx.cases.iter().filter(|c| c.write) {
        let Some(e) = &c.effect else {
            continue;
        };
        let (literals, _) = argument_leaves(c);
        let on_op: Vec<&(String, crate::decisions::WriteEffect)> = consent
            .effects
            .iter()
            .filter(|(_, d)| d.operation == e.operation)
            .collect();
        let covering = on_op.iter().find(|(_, d)| {
            d.effect == e.effect && literals.iter().all(|l| d.arguments.contains(l))
        });
        let mut record = format!(
            "graphos-factory-core decisions add {} --title {} --write-effect {}",
            sh_quote(&dir.display().to_string()),
            sh_quote(&format!(
                "Permit the side effect of the live case {}",
                c.name
            )),
            sh_quote(&format!("{}|{}", e.operation, e.effect)),
        );
        for (path, value) in &literals {
            record.push_str(&format!(
                " --effect-argument={}",
                sh_quote(&format!("{}={}", path, value))
            ));
        }
        let problem = match covering {
            Some(_) => None,
            None => {
                let mut near: Vec<String> = on_op
                    .iter()
                    .map(|(id, d)| {
                        if d.effect != e.effect {
                            format!(
                                "{} permits {}, and tests/live.yaml says {}",
                                id, d.effect, e.effect
                            )
                        } else {
                            let missing: Vec<String> = literals
                                .iter()
                                .filter(|l| !d.arguments.contains(l))
                                .map(|(p, v)| format!("{}={}", p, v))
                                .collect();
                            format!("{} does not name {}", id, missing.join(", "))
                        }
                    })
                    .collect();
                near.extend(
                    consent
                        .ignored
                        .iter()
                        .map(|(id, why)| format!("{} does not count: {}", id, why)),
                );
                Some(format!(
                    "no decision the user resolved with approve permits {} on {} with the literals this case sends{}",
                    e.effect,
                    e.operation,
                    if near.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", near.join("; "))
                    }
                ))
            }
        };
        let mut shown: Vec<String> = vec![format!("  side effect on: {}", e.operation)];
        if literals.is_empty() {
            shown.push("  literals: none (every argument chains from this run)".to_string());
        }
        for (path, value) in &literals {
            shown.push(format!("  literal {} = {}", path, value));
        }
        match covering {
            Some((id, _)) => shown.push(format!("  side effect permitted by: decision {}", id)),
            None => {
                shown.push(
                    "  side effect permitted by: no decision yet. Record it for the user:"
                        .to_string(),
                );
                shown.push(format!("    {}", record));
            }
        }
        let mut lit = Object::new();
        for (path, value) in &literals {
            lit.insert(path.clone(), Value::from(value.as_str()));
        }
        effect_rows.push((
            c.name.clone(),
            crate::json::object(vec![
                ("case", Value::from(c.name.as_str())),
                ("operation", Value::from(e.operation.as_str())),
                ("effect", Value::from(e.effect.as_str())),
                ("what", Value::from(e.what.as_str())),
                ("banner", Value::from(e.banner())),
                ("literals", Value::Object(lit)),
                (
                    "decision",
                    covering
                        .map(|(id, _)| Value::from(id.as_str()))
                        .unwrap_or(Value::Null),
                ),
                ("problem", problem.map(Value::from).unwrap_or(Value::Null)),
                ("record", Value::from(record)),
            ]),
            shown,
        ));
    }
    // What a run without --side-effects does not send: each case with a
    // side effect, and the create of a lifecycle whose cleanup has one
    // (nothing is created that the run could not then remove).
    let mut gated: Vec<(String, String)> = Vec::new();
    for c in ctx.cases.iter().filter(|c| c.write) {
        if let Some(e) = &c.effect {
            gated.push((
                c.name.clone(),
                format!("{}; side effects are not enabled for this run", e.banner()),
            ));
        }
    }
    for l in &contract.lifecycles {
        let Some(e) = l
            .cleanup
            .as_deref()
            .and_then(|c| ctx.case(c))
            .and_then(|c| c.effect.as_ref())
        else {
            continue;
        };
        if !gated.iter().any(|(c, _)| *c == l.create) {
            gated.push((
                l.create.clone(),
                format!(
                    "lifecycle {}'s cleanup {} has a side effect ({}), and side effects are not enabled for this run, so nothing is created",
                    l.name,
                    l.cleanup.as_deref().unwrap_or(""),
                    e.banner()
                ),
            ));
        }
    }

    let mut plan_cases: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for (n, c) in order.iter().enumerate() {
        let (lifecycle, role) = role_of(&c.name).unwrap_or((String::new(), "effect"));
        let wires = ctx.wires(c);
        if let Some(e) = &c.effect {
            lines.push(e.banner());
        }
        if lifecycle.is_empty() {
            lines.push(format!(
                "WRITE {}: {} — no lifecycle, a side effect",
                n + 1,
                c.name
            ));
        } else {
            lines.push(format!(
                "WRITE {}: {} — lifecycle {}, {}",
                n + 1,
                c.name,
                lifecycle,
                role
            ));
        }
        lines.push("  document:".to_string());
        for l in c.canonical.as_deref().unwrap_or("(does not parse)").lines() {
            lines.push(format!("    {}", l));
        }
        if c.chains.is_empty() {
            lines.push(
                "  variables: none (every argument is a literal in the document)".to_string(),
            );
        } else {
            for (var, from, path) in &c.chains {
                lines.push(format!("  variable ${} = {} {}", var, from, path));
            }
        }
        for (field, w) in &wires {
            lines.push(format!(
                "  request: {} {}  ({})",
                w.method.as_deref().unwrap_or("(verb unread)"),
                w.path.as_deref().unwrap_or("(path unread)"),
                field
            ));
            match &w.body {
                Some(b) => {
                    lines.push("  body mapping:".to_string());
                    for l in b.lines() {
                        lines.push(format!("    {}", l));
                    }
                }
                None => lines.push("  body mapping: none".to_string()),
            }
        }
        if let Some((_, _, shown)) = effect_rows.iter().find(|(name, _, _)| *name == c.name) {
            lines.extend(shown.iter().cloned());
        }
        let ops: Vec<Value> = c
            .fields
            .iter()
            .map(|f| {
                crate::json::object(vec![
                    ("field", Value::from(f.name.as_str())),
                    (
                        "connect",
                        Value::from(
                            f.connects
                                .iter()
                                .map(|w| w.printed.clone())
                                .collect::<Vec<_>>(),
                        ),
                    ),
                ])
            })
            .collect();
        plan_cases.push(crate::json::object(vec![
            ("case", Value::from(c.name.as_str())),
            ("lifecycle", Value::from(lifecycle)),
            ("role", Value::from(role)),
            (
                "document",
                c.canonical.clone().map(Value::from).unwrap_or(Value::Null),
            ),
            ("variables", c.variables.clone()),
            ("operations", Value::Array(ops)),
        ]));
    }
    for l in &contract.lifecycles {
        if let Some(r) = &l.residue {
            lines.push(format!(
                "RESIDUE DECLARED: lifecycle {} leaves what {} created: {}",
                l.name, l.create, r
            ));
        }
        if let Some(r) = &l.refused {
            lines.push(format!(
                "REFUSAL EXPECTED: lifecycle {}: {} creates nothing: {}",
                l.name, l.create, r
            ));
        }
    }
    lines.push(format!("base URL: {}", base_url));

    let (target_json, problem, target_line) = match &lookup {
        TargetLookup::Found(id, t) => {
            let problem = match contract.kind.as_deref() {
                Some(k) if k != t.kind => Some((
                    "write-target-mismatch",
                    format!("decision {} declares a {} target, but tests/live.yaml's writes.target is {}", id, t.kind, k),
                )),
                _ => match (&contract.identity, &t.identity) {
                    (Some((case, _)), None) => Some((
                        "write-target-mismatch",
                        format!(
                            "decision {} binds the host alone, but tests/live.yaml reads an identity from {}; record the identity it must read",
                            id, case
                        ),
                    )),
                    (None, Some(v)) => Some((
                        "write-target-mismatch",
                        format!("decision {} names the identity {}, but tests/live.yaml declares no identity case to read it", id, v),
                    )),
                    _ => None,
                },
            };
            let mut tj = target_value(t);
            crate::json::set(&mut tj, "decision", Value::from(id.as_str()));
            (
                tj,
                problem,
                format!(
                    "live: writes: target {} {} ({}), decision {}",
                    t.kind,
                    t.host,
                    t.binding(),
                    id
                ),
            )
        }
        TargetLookup::Undeclared(why) => (
            Value::Null,
            Some(("write-target-undeclared", why.clone())),
            String::new(),
        ),
    };

    // The hash: only with a target, since the target is part of it.
    let hash = match &lookup {
        TargetLookup::Found(_, t) => {
            let mut input = vec![
                ("version", Value::from(PLAN_VERSION)),
                ("cases", Value::Array(plan_cases.clone())),
                (
                    "writes",
                    get(&ctx.live, "writes").cloned().unwrap_or(Value::Null),
                ),
                (
                    "lifecycles",
                    get(&ctx.live, "lifecycles").cloned().unwrap_or(Value::Null),
                ),
                ("source", Value::from(ctx.sources.clone())),
                ("base_url", Value::from(base_url.as_str())),
                ("target", target_value(t)),
            ];
            // Only when tests/live.yaml has the block, so a plan with no
            // side effect keeps the hash it had.
            if let Some(e) = get(&ctx.live, "effects").filter(|e| !e.is_null()) {
                input.push(("effects", e.clone()));
            }
            Some(crate::spans::sha256_hex(&canonical(&crate::json::object(
                input,
            ))))
        }
        TargetLookup::Undeclared(_) => None,
    };
    let approval = hash
        .as_ref()
        .and_then(|h| consent.approved.iter().find(|(_, a)| a == h))
        .map(|(id, _)| id.clone());
    let ignored: Vec<Value> = consent
        .ignored
        .iter()
        .map(|(id, why)| Value::from(format!("{} does not count: {}", id, why)))
        .collect();

    let classes: Vec<Value> = ctx
        .cases
        .iter()
        .map(|c| {
            crate::json::object(vec![
                ("case", Value::from(c.name.as_str())),
                ("class", Value::from(if c.write { "write" } else { "read" })),
                ("reason", Value::from(c.reason.as_str())),
                ("operations", Value::from(c.operations.clone())),
            ])
        })
        .collect();
    let lifecycles: Vec<Value> = contract
        .lifecycles
        .iter()
        .map(|l| {
            let cleanup_vars: Vec<Value> = l
                .cleanup
                .as_deref()
                .and_then(|c| ctx.case(c))
                .map(|c| {
                    c.chains
                        .iter()
                        .map(|(v, _, p)| Value::from(vec![v.clone(), p.clone()]))
                        .collect()
                })
                .unwrap_or_default();
            crate::json::object(vec![
                ("name", Value::from(l.name.as_str())),
                ("create", Value::from(l.create.as_str())),
                ("id", Value::from(l.id.as_str())),
                ("steps", Value::from(l.steps.clone())),
                (
                    "cleanup",
                    l.cleanup.clone().map(Value::from).unwrap_or(Value::Null),
                ),
                (
                    "residue",
                    l.residue.clone().map(Value::from).unwrap_or(Value::Null),
                ),
                (
                    "refused",
                    l.refused.clone().map(Value::from).unwrap_or(Value::Null),
                ),
                ("cleanup_variables", Value::Array(cleanup_vars)),
            ])
        })
        .collect();
    if let Some(h) = &hash {
        lines.push(format!("plan hash: {}", h));
    }
    Ok(crate::json::object(vec![
        ("declared", Value::Bool(contract.declared)),
        (
            "kind",
            contract
                .kind
                .clone()
                .map(Value::from)
                .unwrap_or(Value::Null),
        ),
        (
            "identity",
            match &contract.identity {
                Some((c, p)) => crate::json::object(vec![
                    ("case", Value::from(c.as_str())),
                    ("path", Value::from(p.as_str())),
                ]),
                None => Value::Null,
            },
        ),
        ("max_writes", Value::from(contract.max_writes)),
        ("classes", Value::Array(classes)),
        (
            "violations",
            Value::Array(
                contract
                    .violations
                    .iter()
                    .map(|v| {
                        crate::json::object(vec![
                            ("rule", Value::from(v.rule)),
                            (
                                "case",
                                v.case.clone().map(Value::from).unwrap_or(Value::Null),
                            ),
                            ("message", Value::from(v.message.as_str())),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("lifecycles", Value::Array(lifecycles)),
        ("plan", Value::Array(plan_cases)),
        ("lines", Value::from(lines)),
        ("base_url", Value::from(base_url)),
        ("hash", hash.clone().map(Value::from).unwrap_or(Value::Null)),
        ("target", target_json),
        ("target_line", Value::from(target_line)),
        (
            "target_problem",
            match problem {
                Some((code, msg)) => crate::json::object(vec![
                    ("code", Value::from(code)),
                    ("message", Value::from(msg)),
                ]),
                None => Value::Null,
            },
        ),
        ("approved", Value::Bool(approval.is_some())),
        ("approval", approval.map(Value::from).unwrap_or(Value::Null)),
        ("ignored", Value::Array(ignored)),
        (
            "effects",
            Value::Array(effect_rows.into_iter().map(|(_, row, _)| row).collect()),
        ),
        (
            "gated",
            Value::Array(
                gated
                    .into_iter()
                    .map(|(case, reason)| {
                        crate::json::object(vec![
                            ("case", Value::from(case)),
                            ("reason", Value::from(reason)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]))
}

// ── target ───────────────────────────────────────────────────────────────────

fn target_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &TARGET_FLAGS);
    let dir = PathBuf::from(args.dir());
    let refuse = |code: i32, kind: &str, msg: String| {
        println!(
            "live: writes refused: {} — {}; nothing was written",
            kind, msg
        );
        code
    };
    let (id, t) = match target_decision(&dir) {
        Ok(TargetLookup::Found(id, t)) => (id, t),
        Ok(TargetLookup::Undeclared(why)) => {
            return refuse(3, "write-target-undeclared", format!("{} (not_run)", why))
        }
        Err(e) => {
            eprintln!("live-writes: {}", e);
            return 1;
        }
    };
    let host = match crate::cmd::samples::real_base(&dir) {
        Ok((_, url)) => match host_of(&url) {
            Some(h) => h,
            None => {
                return refuse(
                    1,
                    "write-target-mismatch",
                    format!("the base URL {} names no host", url),
                )
            }
        },
        Err(e) => {
            return refuse(
                1,
                "write-target-mismatch",
                format!("the real base URL cannot be read: {}", e),
            )
        }
    };
    let identity = if args.has("identity-stdin") {
        let mut s = String::new();
        if std::io::stdin().take(4096).read_to_string(&mut s).is_err() {
            eprintln!("live-writes: could not read the identity on stdin");
            return 1;
        }
        Some(s.trim_end_matches('\n').to_string())
    } else {
        None
    };
    let actual = WriteTarget {
        kind: t.kind.clone(),
        host: host.clone(),
        identity,
    };
    if actual != t {
        return refuse(
            1,
            "write-target-mismatch",
            format!(
                "this run would write to {} ({}), but decision {} declares {} ({})",
                host,
                actual.binding(),
                id,
                t.host,
                t.binding()
            ),
        );
    }
    println!(
        "live: writes: target {} {} ({}), decision {}",
        t.kind,
        t.host,
        t.binding(),
        id
    );
    0
}

// ── the ledger ───────────────────────────────────────────────────────────────

pub fn ledger_entries(dir: &Path) -> Result<Vec<Value>, String> {
    let text =
        crate::factory_io::read_to_string_optional(dir, LEDGER).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (i, line) in text.unwrap_or_default().lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v =
            crate::json::parse(line).map_err(|e| format!("{} line {}: {}", LEDGER, i + 1, e))?;
        if get_str(&v, "run").is_none() || get_str(&v, "lifecycle").is_none() {
            return Err(format!(
                "{} line {}: an entry without run and lifecycle",
                LEDGER,
                i + 1
            ));
        }
        out.push(v);
    }
    Ok(out)
}

fn ledger_list_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &LIST_FLAGS);
    let dir = PathBuf::from(args.dir());
    match ledger_entries(&dir) {
        Ok(entries) => {
            for e in entries {
                if args
                    .get("run")
                    .is_none_or(|r| get_str(&e, "run") == Some(r))
                {
                    println!("{}", crate::json::compact(&e));
                }
            }
            0
        }
        Err(e) => {
            eprintln!("live-writes: the ledger cannot be read: {}", e);
            1
        }
    }
}

fn ledger_append_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &NONE_FLAGS);
    let dir = PathBuf::from(args.dir());
    let mut input = String::new();
    if std::io::stdin()
        .take(1 << 20)
        .read_to_string(&mut input)
        .is_err()
    {
        eprintln!("live-writes: could not read the entry on stdin");
        return 1;
    }
    let entry = match crate::json::parse(input.trim()) {
        Ok(v) if get_str(&v, "run").is_some() && get_str(&v, "lifecycle").is_some() => v,
        _ => {
            eprintln!("live-writes: the entry is not a JSON object with run and lifecycle");
            return 1;
        }
    };
    // A ledger that cannot be read is not appended to: the next reader
    // would refuse it anyway, and the entry would be lost behind it.
    if let Err(e) = ledger_entries(&dir) {
        eprintln!("live-writes: the ledger cannot be read: {}", e);
        return 1;
    }
    if let Err(e) = crate::factory_io::create_parent_dir(&dir, LEDGER) {
        eprintln!("live-writes: {}", e);
        return 1;
    }
    let mut line = crate::json::compact(&entry);
    line.push('\n');
    match crate::factory_io::append(&dir, LEDGER, line.as_bytes()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("live-writes: {}", e);
            1
        }
    }
}

fn ledger_remove_cmd(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &REMOVE_FLAGS);
    let dir = PathBuf::from(args.dir());
    let (Some(run), Some(lifecycle)) = (args.get("run"), args.get("lifecycle")) else {
        eprintln!("live-writes: ledger-remove needs --run and --lifecycle");
        return 1;
    };
    let entries = match ledger_entries(&dir) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("live-writes: the ledger cannot be read: {}", e);
            return 1;
        }
    };
    let kept: Vec<Value> = entries
        .into_iter()
        .filter(|e| !(get_str(e, "run") == Some(run) && get_str(e, "lifecycle") == Some(lifecycle)))
        .collect();
    let result = if kept.is_empty() {
        crate::factory_io::remove_file(&dir, LEDGER)
    } else {
        let mut text = String::new();
        for e in &kept {
            text.push_str(&crate::json::compact(e));
            text.push('\n');
        }
        crate::factory_io::write_in_place(&dir, LEDGER, text.as_bytes())
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("live-writes: {}", e);
            1
        }
    }
}
