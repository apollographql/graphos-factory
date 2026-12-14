//! scaffold --live — the first draft of a workspace's live suite (ADR 0143).
//!
//!   scaffold [workspace] --live [--dry-run] [--json]
//!
//! Reached only through `live.sh --draft`, which checks first that the run
//! after the draft can happen, runs the credential check, and sets
//! `GRAPHOS_FACTORY_CORE_LIVE_DRAFT=accepted` for this one command when, and
//! only when, the check ended `accepted` with a JSON answer; the run of the
//! drafted cases follows in the same invocation. Without the variable this
//! refuses (exit 3). The variable is a guard against accident, not a
//! security boundary: anyone can set it by hand.
//!
//! For every selected operation that is neither a live case already (a
//! document under tests/live/ naming its root field, the mapping `evidence`
//! and lint's `live-unaccounted` use) nor an `exclusions:` entry:
//!
//! - a READ, and only when every test holds: selection.yaml says
//!   `graphql.root: query` (a missing root is no read), the inventory does
//!   not read the operation as a write, and the root field's own `@connect`
//!   sends GET — or another verb the inventory records as a read
//!   (`semantics: read`, which only a supplement's `x-semantics` sets for a
//!   non-GET). Anything else selected becomes an `exclusions:` entry whose
//!   reason names the test it failed. A drafted read is a case `{name,
//!   safety: read}` and `tests/live/<name>.graphql` selecting only what the
//!   root field's own connector selection maps, so the read is exactly one
//!   upstream request: a field the connector does not map would be fetched
//!   through another connector (an entity's, per item). Within that: scalar
//!   and enum fields, object fields to `MAX_DEPTH` levels, `__typename` for
//!   an interface (with its own mapped fields) and a union (alone), never a
//!   field with a required argument, a field-level `@connect`, or
//!   `@external`, `@requires` or `@inaccessible` (their names resolved
//!   through `@link`). A list read whose selection names a page-size
//!   argument passes `PAGE_SIZE`; one with none is reported unbounded. Every
//!   document is validated against the schema before anything is written.
//! - a read with required arguments is drafted only when every one can be
//!   chained (`variables: {arg: {from, path}}`) from an earlier case whose
//!   document selects the value: an existing query case, an existing
//!   `safety: write-safe` case, a drafted read or a drafted chained read.
//!   First an inventory `candidate_entity_link` fact for the parameter the
//!   argument fills; then a field of the entity the parameter names: the
//!   parameter (`listingId`, `deck_id`) or, for a one-word one, the path
//!   segment before it (`/services/{id}`) gives the entity and the field,
//!   and the value is that field on an item of that entity's type, or a
//!   field spelled entity-and-field (`listingId`) anywhere. An argument
//!   whose parameter cannot be resolved to an entity is never chained. A
//!   list item is preferred over a single object, then the shallowest field,
//!   then the earliest case. Cases are drafted round by round, so a source
//!   precedes its dependants; a cycle is refused. With no source, nothing is
//!   drafted and the operation is reported as `needs a value`.
//!
//! No `require:` is drafted. Existing cases, documents and exclusions are
//! never rewritten or reordered: new entries are appended and every other
//! byte of tests/live.yaml stays; the spliced file is parsed again and
//! compared with what was meant before anything is written. The writes are
//! all or nothing: on a failure everything this run created is removed and
//! tests/live.yaml is put back. A symbolic link at `tests`, `tests/live`,
//! `tests/live.yaml` or a document is refused. A stray document byte for
//! byte the one being drafted is reused, not renamed around. A second run
//! drafts nothing new.
//!
//! Exit codes: 0 (drafted, or nothing to draft) · 1 usage, an unreadable
//! workspace, a symbolic link under tests/, a tests/live.yaml the splice
//! cannot extend, or a write that failed (rolled back) · 3 the variable is
//! not set.

use crate::args::Args;
use crate::json::{get, get_arr, get_obj, get_str, truthy, Object};
use crate::reconcile::{parse_selection, Node};
use apollo_compiler::ast::Type;
use apollo_compiler::schema::ExtendedType;
use apollo_compiler::validation::Valid;
use apollo_compiler::Schema;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The variable `live.sh --draft` sets for this command once its credential
/// check ended `accepted`, and the value it sets.
pub const GUARD_ENV: &str = "GRAPHOS_FACTORY_CORE_LIVE_DRAFT";
pub const GUARD_VALUE: &str = "accepted";

/// Object nesting a drafted selection reaches: the root field's own type is
/// level 1. Three levels select an item's embedded objects and theirs
/// (`issue { repository { owner } }`) and keep a document short enough to
/// read; anything deeper is a hand-written case's business.
pub const MAX_DEPTH: usize = 3;

/// The page size a drafted list read asks for, when its selection names a
/// page-size argument: enough items to chain from, few enough to read.
pub const PAGE_SIZE: u32 = 5;

/// The reason a drafted exclusion gives a write.
pub const WRITE_REASON: &str = "a write: not sent to a live account by a drafted suite";

const PREFIX: &str = "live: draft:";

/// The top of a tests/live.yaml this command creates.
const NEW_FILE_HEADER: &str = "\
# Live smoke tests, drafted by `live.sh --draft` once the credential check
# had passed, and run by it at once. A drafted case asserts the baseline only:
# no `errors` and non-empty `data`. No `require:` is drafted: add one for each
# field you depend on (a mapped field the API does not send comes back null,
# which the baseline cannot see). A write is excluded, never sent; replace its
# exclusion with a lifecycle (`writes:` and `lifecycles:`) once the user has
# approved a write target, and run it with `live.sh --writes`.
";

/// The first lines of every drafted document.
const DOC_HEADER: &str = "\
# scaffold: drafted by live.sh --draft after the credential check passed.
# It asserts the baseline only (no errors, non-empty data); add a require:
# in tests/live.yaml for the fields you depend on.
";

/// The argument names a selection's `pagination.expose` may give a page
/// size, compared lower-cased without separators.
const PAGE_SIZE_NAMES: &[&str] = &[
    "limit",
    "perpage",
    "pagesize",
    "size",
    "first",
    "count",
    "max",
    "maxresults",
    "top",
    "take",
];

fn fail(msg: &str) -> i32 {
    eprintln!("scaffold: {}", msg);
    1
}

/// One leaf a case's response carries: the jq path to it, the field's name
/// and named type, the object or interface type it belongs to, how many
/// fields deep it is, and whether the path crosses a list.
#[derive(Clone, Debug)]
struct Leaf {
    path: String,
    name: String,
    ty: String,
    parent: String,
    depth: usize,
    in_list: bool,
}

/// An earlier case a variable can be read from.
#[derive(Clone, Debug)]
struct Source {
    case: String,
    /// The operation it exercises (existing cases: the first one mapped).
    op: Option<String>,
    leaves: Vec<Leaf>,
    /// The root field it selects and the key its response carries it under.
    root: Option<(String, String)>,
    /// selection.yaml's `response.envelope` for its operation.
    envelope: Option<String>,
    /// 0 for an existing case and a drafted read with no required
    /// argument; one more than its deepest source for a chained case.
    depth: usize,
}

/// A selected operation still to be accounted for.
struct Pending {
    key: String,
    /// selection.yaml's `graphql.name`, which names the case.
    name: String,
    field: String,
    required: Vec<(String, Type)>,
    /// The drafted body (selection set) and the leaves it selects, rooted
    /// at `.["data"]["<field>"]`.
    body: Option<String>,
    leaves: Vec<Leaf>,
    envelope: Option<String>,
    /// A page-size argument and the literal it is given.
    page_size: Option<String>,
    /// A list read with no page-size argument.
    unbounded: bool,
}

struct Drafted {
    case: String,
    key: String,
    document: String,
    variables: Vec<(String, String, String)>,
    depth: usize,
    page_size: Option<String>,
    unbounded: bool,
    /// A stray document byte for byte this one, kept as it is.
    reused: bool,
}

struct Left {
    key: String,
    reason: String,
    arguments: Vec<String>,
}

/// What the root connector's selection maps on one object: each exposed
/// field, with what it maps below (`None`: no sub-selection).
#[derive(Clone, Debug, Default)]
struct Mapped {
    fields: HashMap<String, Option<Mapped>>,
}

/// The directive names this schema gives the directives that keep a field
/// out of a drafted document.
struct Skip {
    connect: Vec<String>,
    federation: Vec<String>,
}

/// The parameter a GraphQL argument fills, and the static path segment
/// before it when it is a path parameter.
#[derive(Debug)]
struct ParamRef {
    name: String,
    resource: Option<String>,
}

pub fn main(args: &Args) -> i32 {
    if std::env::var(GUARD_ENV).ok().as_deref() != Some(GUARD_VALUE) {
        eprintln!("scaffold: --live drafts live cases only after a credential check has just passed, through live.sh --draft, which runs the drafted cases at once; run live.sh --draft (not_run)");
        return 3;
    }
    for refused in ["op", "force", "status"] {
        if args.has(refused) {
            return fail(&format!(
                "--live drafts every selected operation with no live case or exclusion; it takes no --{}",
                refused
            ));
        }
    }
    let dry_run = args.has("dry-run");
    let json_out = args.has("json");
    let dir = PathBuf::from(args.dir());

    let loaded = match crate::cmd::lock::load(&dir) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    let crate::cmd::lock::Loaded {
        sdl,
        inventory,
        selection,
        schema_file,
        ..
    } = loaded;
    let selection = match selection {
        Some(s) => s,
        None => return fail("no .factory/selection.yaml; nothing is selected"),
    };
    let inventory = inventory.unwrap_or(Value::Object(Object::new()));
    let workspace = match crate::factory_io::read_to_string(&dir, ".factory/workspace.yaml")
        .map_err(|e| e.to_string())
        .and_then(|t| crate::yaml::parse(&t).map_err(|e| format!(".factory/workspace.yaml: {}", e)))
    {
        Ok(w) => w,
        Err(e) => return fail(&e),
    };
    let prefix = get_str(&workspace, "field_prefix")
        .unwrap_or("")
        .to_string();
    let type_prefix = get_str(&workspace, "type_prefix").unwrap_or("").to_string();
    let schema = match Schema::parse(&sdl, &schema_file) {
        Ok(s) => Valid::assume_valid(s),
        Err(e) => return fail(&format!("the schema does not parse: {}", e)),
    };
    let skip = Skip {
        connect: directive_names(&schema, "connect", &["connect"]),
        federation: directive_names(
            &schema,
            "federation",
            &["external", "requires", "inaccessible"],
        ),
    };

    // ── tests/ is untrusted: no symbolic link anywhere we read or write ────
    for rel in ["tests", "tests/live", "tests/live.yaml"] {
        if let Err(e) = refuse_link(&dir, rel) {
            return fail(&format!("{}; nothing was drafted", e));
        }
    }
    let live_rel = "tests/live.yaml";
    let live_text = match read_nofollow(&dir, live_rel) {
        Ok(t) => t,
        Err(e) => return fail(&format!("{}: {}", live_rel, e)),
    };
    let live = match &live_text {
        Some(t) => match crate::yaml::parse(t) {
            Ok(v) => v,
            Err(e) => {
                return fail(&format!(
                    "tests/live.yaml does not parse, so nothing is drafted into it: {}",
                    e
                ))
            }
        },
        None => Value::Null,
    };
    if !live.is_null() && !live.is_object() {
        return fail("tests/live.yaml is not a mapping, so nothing is drafted into it");
    }

    let included: Vec<(String, Value)> = get_obj(&selection, "operations")
        .into_iter()
        .flatten()
        .filter(|(_, e)| truthy(get(e, "include")))
        .map(|(k, e)| (k.clone(), e.clone()))
        .collect();
    let entry_of = |key: &str| included.iter().find(|(k, _)| k == key).map(|(_, e)| e);
    let envelope_of = |key: &str| {
        entry_of(key)
            .and_then(|e| get(e, "response"))
            .and_then(|r| get_str(r, "envelope"))
            .map(str::to_string)
    };
    let field_of = |entry: &Value| -> Option<String> {
        get(entry, "graphql")
            .and_then(|g| get_str(g, "name"))
            .map(|n| format!("{}_{}", prefix, n))
    };
    // The mapping evidence uses: a case covers every selected operation whose
    // root field its document names as a whole word.
    let ops_in_doc = |text: &str| -> Vec<String> {
        included
            .iter()
            .filter_map(|(k, e)| field_of(e).map(|f| (k, f)))
            .filter(|(_, f)| {
                Regex::new(&format!(r"\b{}\b", regex::escape(f)))
                    .unwrap()
                    .is_match(text)
            })
            .map(|(k, _)| k.clone())
            .collect()
    };
    let mut accounted: HashSet<String> = HashSet::new();
    let mut case_names: HashSet<String> = HashSet::new();
    let mut sources: Vec<Source> = Vec::new();
    for case in get_arr(&live, "cases").into_iter().flatten() {
        let Some(name) = get_str(case, "name") else {
            continue;
        };
        case_names.insert(name.to_string());
        let rel = format!("tests/live/{}.graphql", name);
        if let Err(e) = refuse_link(&dir, &rel) {
            return fail(&format!("{}; nothing was drafted", e));
        }
        let Ok(Some(text)) = read_nofollow(&dir, &rel) else {
            continue;
        };
        let ops = ops_in_doc(&text);
        accounted.extend(ops.iter().cloned());
        // An existing case is a source when it reads, or when a person
        // marked it write-safe, so reading its response sends nothing new.
        // Such a case is sent only with `live.sh --writes`; without it the
        // drafted case that chains from it is reported as not run.
        let write_safe = get_str(case, "safety") == Some("write-safe");
        if let Some((root, leaves)) = existing_leaves(&schema, &text, name, write_safe) {
            sources.push(Source {
                case: name.to_string(),
                op: ops.first().cloned(),
                envelope: ops.first().and_then(|k| envelope_of(k)),
                leaves,
                root: Some(root),
                depth: 0,
            });
        }
    }
    for x in get_arr(&live, "exclusions").into_iter().flatten() {
        if let Some(op) = get_str(x, "operation") {
            accounted.insert(op.trim().to_string());
        }
    }

    // ── what is drafted ─────────────────────────────────────────────────────
    let mut exclusions: Vec<(String, String)> = Vec::new();
    let mut left: Vec<Left> = Vec::new();
    let mut pending: Vec<Pending> = Vec::new();
    let mut drafted: Vec<Drafted> = Vec::new();
    let verb_re = Regex::new(r"\b(GET|POST|PUT|PATCH|DELETE|HEAD)\s*:").unwrap();
    for (key, entry) in &included {
        if accounted.contains(key) {
            continue;
        }
        let Some(gql_name) = get(entry, "graphql").and_then(|g| get_str(g, "name")) else {
            left.push(Left {
                key: key.clone(),
                reason: "selection.yaml gives it no graphql.name".to_string(),
                arguments: vec![],
            });
            continue;
        };
        let field = format!("{}_{}", prefix, gql_name);
        let test = read_test(key, entry, &inventory, &sdl, &field);
        let (method, confirmed_read) = (test.method.clone(), test.confirmed_read);
        if let Some(reason) = test.write {
            exclusions.push((key.clone(), reason));
            continue;
        }
        let Some(def) = root_field(&schema, "Query", &field) else {
            left.push(Left {
                key: key.clone(),
                reason: format!("Query.{} is not in the schema", field),
                arguments: vec![],
            });
            continue;
        };
        let field_text = crate::lint::root_field_text(&sdl, "Query", &field).unwrap_or_default();
        let verb = verb_re.captures(&field_text).map(|m| m[1].to_string());
        if verb.as_deref() != Some("GET")
            && !(confirmed_read && verb.as_deref() == Some(method.as_str()))
        {
            exclusions.push((
                key.clone(),
                "its connector's verb cannot be read, so it is not known to be a read: not sent by a drafted suite".to_string(),
            ));
            continue;
        }
        let required: Vec<(String, Type)> = def
            .arguments
            .iter()
            .filter(|a| a.ty.is_non_null() && a.default_value.is_none())
            .map(|a| (a.name.to_string(), (*a.ty).clone()))
            .collect();
        let mapped = connector_mapped(&field_text);
        let root_path = format!(".{}{}", seg("data"), seg(&field));
        let mut leaves = Vec::new();
        let body = selection_for(
            &schema,
            &skip,
            &def.ty,
            Some(&mapped),
            1,
            1,
            &root_path,
            false,
            &mut leaves,
        );
        if body.is_none() && !is_leaf(&schema, def.ty.inner_named_type()) {
            left.push(Left {
                key: key.clone(),
                reason: format!(
                    "{} returns {}, and its connector maps no field of it that can be selected within {} levels",
                    field,
                    def.ty.inner_named_type(),
                    MAX_DEPTH
                ),
                arguments: vec![],
            });
            continue;
        }
        // A page size, when the selection names one the field takes.
        let page_size = get(entry, "pagination")
            .and_then(|p| get_arr(p, "expose"))
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|n| {
                PAGE_SIZE_NAMES.contains(&norm(n).as_str())
                    && def.arguments.iter().any(|a| {
                        a.name == *n && !a.ty.is_non_null() && a.ty.inner_named_type() == "Int"
                    })
            })
            .map(|n| format!("{}: {}", n, PAGE_SIZE));
        let unbounded = def.ty.is_list() && page_size.is_none();
        pending.push(Pending {
            key: key.clone(),
            name: gql_name.to_string(),
            field,
            required,
            body,
            leaves,
            envelope: envelope_of(key),
            page_size,
            unbounded,
        });
    }

    let links = crate::cmd::inventory_links::candidate_links(&inventory);
    let shapes = get_obj(&inventory, "shapes").cloned().unwrap_or_default();
    let ctx = Ctx {
        links: &links,
        shapes: &shapes,
        schema: &schema,
        inventory: &inventory,
        sdl: &sdl,
        type_prefix: &type_prefix,
    };

    // The e2e scaffold's name for the operation's case, `snake(name)`, with
    // `_2`, `_3`… when a case or a different document already has it. A
    // stray document byte for byte the one being drafted is reused.
    let mut taken: HashSet<String> = case_names.clone();
    let mut name_for =
        |name: &str, render: &dyn Fn(&str) -> String| -> Result<(String, String, bool), String> {
            let base = crate::cmd::scaffold::snake(name);
            let mut n = 1;
            loop {
                let candidate = if n == 1 {
                    base.clone()
                } else {
                    format!("{}_{}", base, n)
                };
                n += 1;
                if taken.contains(&candidate) {
                    continue;
                }
                let rel = format!("tests/live/{}.graphql", candidate);
                refuse_link(&dir, &rel)?;
                let document = render(&candidate);
                match read_nofollow(&dir, &rel).map_err(|e| format!("{}: {}", rel, e))? {
                    Some(existing) if existing == document => {
                        taken.insert(candidate.clone());
                        return Ok((candidate, document, true));
                    }
                    Some(_) => continue,
                    None => {
                        taken.insert(candidate.clone());
                        return Ok((candidate, document, false));
                    }
                }
            }
        };

    // Round 0: the reads that need nothing.
    let mut waiting: Vec<Pending> = Vec::new();
    for p in pending {
        if p.required.is_empty() {
            let literals: Vec<String> = p.page_size.iter().cloned().collect();
            let (case, document, reused) = match name_for(&p.name, &|c: &str| {
                render_document(c, &p.field, &[], &literals, p.body.as_deref())
            }) {
                Ok(x) => x,
                Err(e) => return fail(&format!("{}; nothing was drafted", e)),
            };
            sources.push(Source {
                case: case.clone(),
                op: Some(p.key.clone()),
                leaves: p.leaves.clone(),
                root: Some((p.field.clone(), p.field.clone())),
                envelope: p.envelope.clone(),
                depth: 0,
            });
            drafted.push(Drafted {
                case,
                key: p.key,
                document,
                variables: vec![],
                depth: 0,
                page_size: p.page_size,
                unbounded: p.unbounded,
                reused,
            });
        } else {
            waiting.push(p);
        }
    }
    // Then round by round: an operation is drafted once every required
    // argument has a source among the cases before this round, so its
    // sources always precede it in the file.
    loop {
        let mut progressed = Vec::new();
        let mut still = Vec::new();
        for p in waiting {
            let chain = p
                .required
                .iter()
                .map(|(arg, ty)| {
                    find_source(&sources, &p, arg, ty, &ctx)
                        .map(|(s, path)| (arg.clone(), s.case.clone(), path, s.depth))
                })
                .collect::<Option<Vec<_>>>();
            match chain {
                Some(chain) => progressed.push((p, chain)),
                None => still.push(p),
            }
        }
        if progressed.is_empty() {
            waiting = still;
            break;
        }
        let mut round = Vec::new();
        for (p, chain) in progressed {
            let depth = 1 + chain.iter().map(|c| c.3).max().unwrap_or(0);
            let vars: Vec<(String, String)> = p
                .required
                .iter()
                .map(|(a, t)| (a.clone(), t.to_string()))
                .collect();
            let literals: Vec<String> = p.page_size.iter().cloned().collect();
            let (case, document, reused) = match name_for(&p.name, &|c: &str| {
                render_document(c, &p.field, &vars, &literals, p.body.as_deref())
            }) {
                Ok(x) => x,
                Err(e) => return fail(&format!("{}; nothing was drafted", e)),
            };
            round.push(Source {
                case: case.clone(),
                op: Some(p.key.clone()),
                leaves: p.leaves.clone(),
                root: Some((p.field.clone(), p.field.clone())),
                envelope: p.envelope.clone(),
                depth,
            });
            drafted.push(Drafted {
                case,
                key: p.key,
                document,
                variables: chain
                    .into_iter()
                    .map(|(a, s, path, _)| (a, s, path))
                    .collect(),
                depth,
                page_size: p.page_size,
                unbounded: p.unbounded,
                reused,
            });
        }
        sources.extend(round);
        waiting = still;
    }
    // What is left needs a value: say which arguments, and whether the only
    // sources are other operations that need a value themselves.
    let blocked_sources: Vec<Source> = waiting
        .iter()
        .map(|p| Source {
            case: p.key.clone(),
            op: Some(p.key.clone()),
            leaves: p.leaves.clone(),
            root: Some((p.field.clone(), p.field.clone())),
            envelope: p.envelope.clone(),
            depth: 0,
        })
        .collect();
    let mut needs: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut missing_of: HashMap<String, Vec<(String, Vec<String>, bool, bool)>> = HashMap::new();
    for p in &waiting {
        let mut missing = Vec::new();
        for (arg, ty) in &p.required {
            if find_source(&sources, p, arg, ty, &ctx).is_some() {
                continue;
            }
            let resolvable = param_of(&sdl, &inventory, &p.key, &p.field, arg)
                .and_then(|r| entity_of(&r))
                .is_some()
                || links.iter().any(|l| l.operation == p.key);
            let from_blocked: Vec<String> = blocked_sources
                .iter()
                .filter(|s| find_source(std::slice::from_ref(*s), p, arg, ty, &ctx).is_some())
                .map(|s| s.case.clone())
                .collect();
            needs
                .entry(p.key.clone())
                .or_default()
                .extend(from_blocked.iter().cloned());
            missing.push((arg.clone(), from_blocked, resolvable, ty.is_list()));
        }
        missing_of.insert(p.key.clone(), missing);
    }
    for p in &waiting {
        let missing = missing_of.remove(&p.key).unwrap_or_default();
        let cycle = cycle_through(&p.key, &needs);
        let why: Vec<String> = missing
            .iter()
            .map(|(arg, others, resolvable, is_list)| {
                if others.is_empty() && *is_list {
                    format!("{}: a list argument is never chained (a case passes one value)", arg)
                } else if others.is_empty() && !resolvable {
                    format!(
                        "{}: the parameter it fills names no entity a response could carry, so it is never chained",
                        arg
                    )
                } else if others.is_empty() {
                    format!(
                        "{}: no earlier case's response carries it on the entity its parameter names",
                        arg
                    )
                } else if let Some(c) = cycle.as_ref().filter(|c| others.contains(&c[1])) {
                    format!("{}: only from a cycle, {}", arg, c.join(" -> "))
                } else if others.len() == 1 {
                    format!(
                        "{}: only {} carries it, which needs a value itself",
                        arg, others[0]
                    )
                } else {
                    format!(
                        "{}: only {} carry it, and they need a value themselves",
                        arg,
                        others.join(", ")
                    )
                }
            })
            .collect();
        left.push(Left {
            key: p.key.clone(),
            reason: why.join("; "),
            arguments: missing.into_iter().map(|(a, _, _, _)| a).collect(),
        });
    }

    // ── validate ────────────────────────────────────────────────────────────
    let mut removed: HashSet<String> = HashSet::new();
    drafted.retain(|d| {
        match apollo_compiler::ExecutableDocument::parse_and_validate(
            &schema,
            &d.document,
            format!("tests/live/{}.graphql", d.case),
        ) {
            Ok(_) => true,
            Err(e) => {
                removed.insert(d.case.clone());
                left.push(Left {
                    key: d.key.clone(),
                    reason: format!(
                        "the drafted document does not validate against the schema, so it is not written (a drafter defect): {}",
                        e.errors.to_string().lines().next().unwrap_or("")
                    ),
                    arguments: vec![],
                });
                false
            }
        }
    });
    // A case chained from one that is not written goes with it.
    loop {
        let gone: Vec<usize> = (0..drafted.len())
            .filter(|&i| {
                drafted[i]
                    .variables
                    .iter()
                    .any(|(_, from, _)| removed.contains(from))
            })
            .collect();
        if gone.is_empty() {
            break;
        }
        for &i in gone.iter().rev() {
            let d = drafted.remove(i);
            removed.insert(d.case.clone());
            left.push(Left {
                key: d.key.clone(),
                reason: "the case it chains from was not written".to_string(),
                arguments: d.variables.iter().map(|v| v.0.clone()).collect(),
            });
        }
    }

    // ── splice ──────────────────────────────────────────────────────────────
    let case_items: Vec<String> = drafted.iter().map(case_item).collect();
    let excl_items: Vec<String> = exclusions
        .iter()
        .map(|(k, why)| {
            format!(
                "- operation: {}\n  reason: {}\n",
                Value::from(k.as_str()),
                Value::from(why.as_str())
            )
        })
        .collect();
    let anything = !case_items.is_empty() || !excl_items.is_empty();
    let new_text = if !anything {
        None
    } else {
        let spliced = match &live_text {
            Some(t) => {
                splice(t, "cases", &case_items).and_then(|t| splice(&t, "exclusions", &excl_items))
            }
            None => Ok(format!(
                "{}{}{}",
                NEW_FILE_HEADER,
                block("cases", &case_items),
                block("exclusions", &excl_items)
            )),
        };
        let spliced = match spliced {
            Ok(s) => s,
            Err(e) => return fail(&format!("tests/live.yaml: {}; nothing was written", e)),
        };
        // The spliced file must read back as the old one plus the new items.
        let mut expected = if live.is_object() {
            live.clone()
        } else {
            Value::Object(Object::new())
        };
        for (key, items) in [("cases", &case_items), ("exclusions", &excl_items)] {
            let mut list = get_arr(&expected, key).cloned().unwrap_or_default();
            for i in items.iter() {
                list.push(
                    crate::yaml::parse(i)
                        .ok()
                        .and_then(|v| v.as_array().and_then(|a| a.first().cloned()))
                        .unwrap_or(Value::Null),
                );
            }
            if let Value::Object(m) = &mut expected {
                // A new file writes both keys, `key: []` when empty.
                if !list.is_empty() || m.contains_key(key) || live_text.is_none() {
                    m.insert(key.to_string(), Value::Array(list));
                }
            }
        }
        let why = live_text
            .as_deref()
            .and_then(splice_obstacle)
            .map(|o| format!(" ({} stopped it)", o))
            .unwrap_or_default();
        match crate::yaml::parse(&spliced) {
            Ok(v) if v == expected => Some(spliced),
            Ok(_) => {
                return fail(&format!(
                    "tests/live.yaml: the appended entries do not read back as written{}, so nothing was written; add them by hand",
                    why
                ))
            }
            Err(e) => {
                return fail(&format!(
                    "tests/live.yaml: the appended entries do not parse ({}){}, so nothing was written; add them by hand",
                    e, why
                ))
            }
        }
    };

    // ── write, all or nothing ───────────────────────────────────────────────
    let mut written: Vec<String> = Vec::new();
    if !dry_run {
        let docs: Vec<(String, &str)> = drafted
            .iter()
            .filter(|d| !d.reused)
            .map(|d| {
                (
                    format!("tests/live/{}.graphql", d.case),
                    d.document.as_str(),
                )
            })
            .collect();
        match write_all(&dir, &docs, new_text.as_deref(), live_text.as_deref()) {
            Ok(w) => written = w,
            Err(e) => return fail(&e),
        }
    }

    // ── report ──────────────────────────────────────────────────────────────
    let mut lines: Vec<String> = Vec::new();
    for d in &drafted {
        let mut line = format!("{} case {} ({})", PREFIX, d.case, d.key);
        if !d.variables.is_empty() {
            line.push_str(&format!(
                ", chained: {}",
                d.variables
                    .iter()
                    .map(|(a, from, path)| format!("${} from {} {}", a, from, path))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        if let Some(ps) = &d.page_size {
            line.push_str(&format!(", page size {}", ps));
        } else if d.unbounded {
            line.push_str(", unbounded: a list with no page-size argument in its selection");
        }
        if d.reused {
            line.push_str(", its document already there byte for byte");
        }
        lines.push(line);
    }
    for (k, why) in &exclusions {
        lines.push(format!("{} exclusion {} — {}", PREFIX, k, why));
    }
    for l in &left {
        if l.arguments.is_empty() {
            lines.push(format!("{} not drafted: {} — {}", PREFIX, l.key, l.reason));
        } else {
            lines.push(format!(
                "{} needs a value: {} — {} ({})",
                PREFIX,
                l.key,
                l.arguments.join(", "),
                l.reason
            ));
        }
    }
    let chained = drafted.iter().filter(|d| !d.variables.is_empty()).count();
    if !anything && left.is_empty() {
        lines.push(format!(
            "{} every selected operation already has a live case or an exclusion; nothing to draft",
            PREFIX
        ));
    } else {
        lines.push(format!(
            "{} {} case(s) drafted ({} chained), {} exclusion(s) added, {} operation(s) left for a person; {}",
            PREFIX,
            drafted.len(),
            chained,
            exclusions.len(),
            left.len(),
            if dry_run {
                "dry run, nothing written".to_string()
            } else if written.is_empty() {
                "nothing written".to_string()
            } else {
                format!("wrote {}", written.join(", "))
            }
        ));
    }
    if json_out {
        for l in &lines {
            eprintln!("{}", l);
        }
        let out = crate::json::object(vec![
            ("dry_run", Value::Bool(dry_run)),
            (
                "drafted",
                Value::Array(
                    drafted
                        .iter()
                        .map(|d| {
                            let mut vars = Object::new();
                            for (a, from, path) in &d.variables {
                                vars.insert(
                                    a.clone(),
                                    crate::json::object(vec![
                                        ("from", Value::from(from.as_str())),
                                        ("path", Value::from(path.as_str())),
                                    ]),
                                );
                            }
                            crate::json::object(vec![
                                ("case", Value::from(d.case.as_str())),
                                ("operation", Value::from(d.key.as_str())),
                                (
                                    "document",
                                    Value::from(format!("tests/live/{}.graphql", d.case)),
                                ),
                                ("variables", Value::Object(vars)),
                                ("depth", Value::from(d.depth)),
                                (
                                    "page_size",
                                    d.page_size
                                        .as_deref()
                                        .map(Value::from)
                                        .unwrap_or(Value::Null),
                                ),
                                ("unbounded", Value::Bool(d.unbounded)),
                                ("reused", Value::Bool(d.reused)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "exclusions",
                Value::Array(
                    exclusions
                        .iter()
                        .map(|(k, why)| {
                            crate::json::object(vec![
                                ("operation", Value::from(k.as_str())),
                                ("reason", Value::from(why.as_str())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "left",
                Value::Array(
                    left.iter()
                        .map(|l| {
                            crate::json::object(vec![
                                ("operation", Value::from(l.key.as_str())),
                                ("reason", Value::from(l.reason.as_str())),
                                (
                                    "arguments",
                                    Value::Array(
                                        l.arguments
                                            .iter()
                                            .map(|a| Value::from(a.as_str()))
                                            .collect(),
                                    ),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "written",
                Value::Array(written.iter().map(|w| Value::from(w.as_str())).collect()),
            ),
        ]);
        println!("{}", crate::json::pretty(&out));
    } else {
        for l in &lines {
            println!("{}", l);
        }
    }
    0
}

/// Everything `find_source` reads besides the sources.
struct Ctx<'a> {
    links: &'a [crate::cmd::inventory_links::CandidateLink],
    shapes: &'a Object,
    schema: &'a Valid<Schema>,
    inventory: &'a Value,
    sdl: &'a str,
    type_prefix: &'a str,
}

/// What [`read_test`] found for one selected operation.
pub struct ReadTest {
    /// Why the operation is not a read a live suite may send unasked, the
    /// first test it failed; `None` when every test held.
    pub write: Option<String>,
    /// The operation's HTTP method, from the inventory or its key.
    pub method: String,
    /// The inventory records a non-GET verb as a read (`semantics: read`).
    pub confirmed_read: bool,
}

/// The test a live suite applies before it sends an operation as a read:
/// selection.yaml selects it as a Query, the inventory does not read it as a
/// write, and the root field's own `@connect` sends GET, or the non-GET verb
/// the inventory records as a read. The drafter excludes what fails it, and
/// `live.sh` sends what fails it only with `--writes`.
pub fn read_test(key: &str, entry: &Value, inventory: &Value, sdl: &str, field: &str) -> ReadTest {
    let verb_re = Regex::new(r"\b(GET|POST|PUT|PATCH|DELETE|HEAD)\s*:").unwrap();
    let op = inventory_op(inventory, key);
    let method = op
        .and_then(|o| get_str(o, "method"))
        .map(str::to_ascii_uppercase)
        .or_else(|| key.split_once(':').map(|(m, _)| m.to_ascii_uppercase()))
        .unwrap_or_default();
    let semantics = op
        .and_then(|o| get_str(o, "semantics"))
        .map(str::to_string)
        .unwrap_or_else(|| {
            if matches!(method.as_str(), "GET" | "HEAD") {
                "read".to_string()
            } else {
                "write".to_string()
            }
        });
    // Is it a read? Every test must hold; the first that fails is the
    // exclusion's reason.
    let write = match get(entry, "graphql").and_then(|g| get_str(g, "root")) {
        Some("mutation") => Some(WRITE_REASON.to_string()),
        Some("query") => None,
        _ => Some(
            "no graphql.root: query in selection.yaml, so it is not a read a drafted suite may send"
                .to_string(),
        ),
    }
    .or_else(|| {
        (semantics == "write").then(|| {
            "selected as a Query, but the inventory reads it as a write: not sent by a drafted suite"
                .to_string()
        })
    });
    // A non-GET is a read only when the inventory says so of that very
    // verb: `semantics: read` on a non-GET operation, which only a
    // supplement's `x-semantics` records. A GET's default `read` says
    // nothing about a connector that sends something else.
    let confirmed_read = semantics == "read" && !matches!(method.as_str(), "GET" | "HEAD");
    let write = write.or_else(|| {
        let text = crate::lint::root_field_text(sdl, "Query", field)?;
        let verb = verb_re.captures(&text).map(|m| m[1].to_string())?;
        (verb != "GET" && !(confirmed_read && verb == method)).then(|| {
            format!(
                "its connector sends {}, and the inventory does not record that as a read: not sent by a drafted suite",
                verb
            )
        })
    });
    ReadTest {
        write,
        method,
        confirmed_read,
    }
}

fn inventory_op<'v>(inventory: &'v Value, key: &str) -> Option<&'v Value> {
    get_arr(inventory, "operations")
        .into_iter()
        .flatten()
        .find(|o| get_str(o, "key") == Some(key))
}

fn root_field<'s>(
    schema: &'s Schema,
    root: &str,
    field: &str,
) -> Option<&'s apollo_compiler::schema::FieldDefinition> {
    match schema.types.get(root)? {
        ExtendedType::Object(o) => o.fields.get(field).map(|f| &***f),
        _ => None,
    }
}

fn is_leaf(schema: &Schema, named: &str) -> bool {
    match schema.types.get(named) {
        Some(ExtendedType::Scalar(_)) | Some(ExtendedType::Enum(_)) => true,
        Some(_) => false,
        // A built-in scalar the parsed schema does not list.
        None => matches!(named, "String" | "Int" | "Float" | "Boolean" | "ID"),
    }
}

/// One jq path step that works for any field name on jq 1.6 and 1.7:
/// `["name"]`.
fn seg(name: &str) -> String {
    format!("[{}]", Value::from(name))
}

/// The jq steps a value of type `ty` takes to its first item: `[0]` per
/// list level.
fn list_steps(ty: &Type) -> (String, bool) {
    let mut steps = String::new();
    let mut t = ty;
    while t.is_list() {
        steps.push_str("[0]");
        t = t.item_type();
    }
    let crossed = !steps.is_empty();
    (steps, crossed)
}

/// The names `spec` (a `@link`ed specification: `federation`, `connect`)
/// gives each of `directives` in this schema: the imported name (or its
/// `as:`), else `<prefix>__<name>`; the bare name when the schema links no
/// such specification.
pub fn directive_names(schema: &Schema, spec: &str, directives: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut linked = false;
    for link in schema.schema_definition.directives.get_all("link") {
        let url = link
            .specified_argument_by_name("url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !url.contains(&format!("/{}/", spec)) {
            continue;
        }
        linked = true;
        let prefix = link
            .specified_argument_by_name("as")
            .and_then(|v| v.as_str())
            .unwrap_or(spec)
            .to_string();
        let imports: Vec<(String, String)> = link
            .specified_argument_by_name("import")
            .and_then(|v| v.as_list())
            .into_iter()
            .flatten()
            .filter_map(|i| {
                if let Some(s) = i.as_str() {
                    return Some((s.to_string(), s.to_string()));
                }
                let o = i.as_object()?;
                let field = |n: &str| {
                    o.iter()
                        .find(|(k, _)| k.as_str() == n)
                        .and_then(|(_, v)| v.as_str())
                        .map(str::to_string)
                };
                let name = field("name")?;
                Some((name.clone(), field("as").unwrap_or(name)))
            })
            .collect();
        for d in directives {
            let at = format!("@{}", d);
            match imports.iter().find(|(n, _)| *n == at) {
                Some((_, alias)) => out.push(alias.trim_start_matches('@').to_string()),
                None => out.push(format!("{}__{}", prefix, d)),
            }
        }
    }
    if !linked {
        out.extend(directives.iter().map(|d| d.to_string()));
    }
    out
}

/// What the root field's own `@connect(selection:)` maps, as a tree of
/// exposed names. A rooted node (`$.data { … }`) hoists its children; a
/// spread (an abstract type's arms) maps nothing here.
fn connector_mapped(field_text: &str) -> Mapped {
    let block = Regex::new(r#"(?s)\bselection\s*:\s*"""(.*?)""""#).unwrap();
    let line = Regex::new(r#"\bselection\s*:\s*"([^"]*)""#).unwrap();
    let text = block
        .captures(field_text)
        .map(|m| m[1].to_string())
        .or_else(|| line.captures(field_text).map(|m| m[1].to_string()))
        .unwrap_or_default();
    mapped_of(&parse_selection(&text))
}

fn mapped_of(nodes: &[Node]) -> Mapped {
    let mut m = Mapped::default();
    for n in nodes {
        if n.spread.is_some() {
            continue;
        }
        if n.rooted && n.alias.is_none() {
            if let Some(children) = &n.children {
                let inner = mapped_of(children);
                m.fields.extend(inner.fields);
            }
            continue;
        }
        let Some(name) = n
            .alias
            .clone()
            .or_else(|| n.key.as_ref().and_then(|k| k.last().cloned()))
        else {
            continue;
        };
        let below = match &n.children {
            Some(children) => Some(mapped_of(children)),
            None if !n.literal_keys.is_empty() => Some(Mapped {
                fields: n.literal_keys.iter().map(|k| (k.clone(), None)).collect(),
            }),
            None => None,
        };
        m.fields.insert(name, below);
    }
    m
}

/// The selection set for a value of type `ty` at nesting `level`, indented
/// `indent` levels, its leaves recorded under `path`; only fields `mapped`
/// names, and none of the fields `skip` keeps out. None when nothing can be
/// selected (and for a leaf type, which takes no selection set).
#[allow(clippy::too_many_arguments)]
fn selection_for(
    schema: &Schema,
    skip: &Skip,
    ty: &Type,
    mapped: Option<&Mapped>,
    level: usize,
    indent: usize,
    path: &str,
    in_list: bool,
    leaves: &mut Vec<Leaf>,
) -> Option<String> {
    let named = ty.inner_named_type().as_str();
    let (steps, crossed) = list_steps(ty);
    let here = format!("{}{}", path, steps);
    let in_list = in_list || crossed;
    let pad = "  ".repeat(indent);
    let (fields, typename) = match schema.types.get(named)? {
        ExtendedType::Object(o) => (Some(&o.fields), false),
        ExtendedType::Interface(i) => (Some(&i.fields), true),
        ExtendedType::Union(_) => (None, true),
        _ => return None,
    };
    let mut out = String::new();
    if typename {
        out.push_str(&format!("{}__typename\n", pad));
    }
    for (name, def) in fields.into_iter().flatten() {
        if name.as_str().starts_with("__")
            || skip
                .connect
                .iter()
                .chain(skip.federation.iter())
                .any(|d| def.directives.get(d.as_str()).is_some())
            || def
                .arguments
                .iter()
                .any(|a| a.ty.is_non_null() && a.default_value.is_none())
        {
            continue;
        }
        // Only what the root connector maps: anything else is fetched
        // through another connector, once per item.
        let below = match mapped {
            Some(m) => match m.fields.get(name.as_str()) {
                Some(b) => b.as_ref(),
                None => continue,
            },
            None => None,
        };
        let child = def.ty.inner_named_type().as_str();
        let child_path = format!("{}{}", here, seg(name));
        if is_leaf(schema, child) {
            out.push_str(&format!("{}{}\n", pad, name));
            let (_, child_list) = list_steps(&def.ty);
            if !child_list {
                leaves.push(Leaf {
                    path: child_path,
                    name: name.to_string(),
                    ty: child.to_string(),
                    parent: named.to_string(),
                    depth: level,
                    in_list,
                });
            }
        } else if level < MAX_DEPTH {
            // A composite field the connector maps with no sub-selection
            // says nothing about its fields: left out.
            let Some(below) = below else {
                continue;
            };
            let mut sub = Vec::new();
            if let Some(body) = selection_for(
                schema,
                skip,
                &def.ty,
                Some(below),
                level + 1,
                indent + 1,
                &child_path,
                in_list,
                &mut sub,
            ) {
                out.push_str(&format!("{}{} {{\n{}{}}}\n", pad, name, body, pad));
                leaves.extend(sub);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// The leaves an existing case's document selects, when it is a query (or
/// a mutation a person marked write-safe) whose fields the schema knows.
fn existing_leaves(
    schema: &Valid<Schema>,
    text: &str,
    name: &str,
    write_safe: bool,
) -> Option<((String, String), Vec<Leaf>)> {
    use apollo_compiler::executable::{ExecutableDocument, OperationType, Selection, SelectionSet};
    let doc = match ExecutableDocument::parse(schema, text, format!("tests/live/{}.graphql", name))
    {
        Ok(d) => d,
        Err(with_errors) => with_errors.partial,
    };
    let op = doc.operations.iter().next()?;
    match op.operation_type {
        OperationType::Query => {}
        OperationType::Mutation if write_safe => {}
        _ => return None,
    }
    fn walk(
        doc: &ExecutableDocument,
        set: &SelectionSet,
        path: &str,
        depth: usize,
        in_list: bool,
        seen: &mut HashSet<String>,
        out: &mut Vec<Leaf>,
    ) {
        for sel in &set.selections {
            match sel {
                Selection::Field(f) => {
                    let (steps, crossed) = list_steps(&f.definition.ty);
                    let key = f.response_key();
                    if f.selection_set.selections.is_empty() {
                        if !crossed && !key.as_str().starts_with("__") {
                            out.push(Leaf {
                                path: format!("{}{}", path, seg(key)),
                                name: f.name.to_string(),
                                ty: f.definition.ty.inner_named_type().to_string(),
                                parent: set.ty.to_string(),
                                depth,
                                in_list,
                            });
                        }
                    } else {
                        walk(
                            doc,
                            &f.selection_set,
                            &format!("{}{}{}", path, seg(key), steps),
                            depth + 1,
                            in_list || crossed,
                            seen,
                            out,
                        );
                    }
                }
                Selection::InlineFragment(i) => {
                    walk(doc, &i.selection_set, path, depth, in_list, seen, out)
                }
                Selection::FragmentSpread(s) => {
                    if seen.insert(s.fragment_name.to_string()) {
                        if let Some(fr) = doc.fragments.get(&s.fragment_name) {
                            walk(doc, &fr.selection_set, path, depth, in_list, seen, out);
                        }
                    }
                }
            }
        }
    }
    let root = op.selection_set.selections.iter().find_map(|s| match s {
        Selection::Field(f) => Some((f.name.to_string(), f.response_key().to_string())),
        _ => None,
    })?;
    let mut out = Vec::new();
    walk(
        &doc,
        &op.selection_set,
        &format!(".{}", seg("data")),
        0,
        false,
        &mut HashSet::new(),
        &mut out,
    );
    Some((root, out))
}

/// Whether a value of a field of type `field_ty` can be passed to an
/// argument of type `arg_ty` (named types, no lists).
fn compatible(arg_ty: &str, field_ty: &str) -> bool {
    arg_ty == field_ty
        || (arg_ty == "ID" && matches!(field_ty, "String" | "Int"))
        || (arg_ty == "String" && field_ty == "ID")
}

/// Lower case, letters and digits only.
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A name's words: split at `_`, `-`, `.` and before an upper-case letter
/// that follows a lower-case one or a digit.
fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c == '_' || c == '-' || c == '.' || c == ' ' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A plural resource name's singular, roughly: `listings` → `listing`,
/// `categories` → `category`; `address` stays.
fn singular(s: &str) -> String {
    let s = norm(s);
    if let Some(stem) = s.strip_suffix("ies") {
        format!("{}y", stem)
    } else if s.ends_with("ss") {
        s
    } else if let Some(stem) = s.strip_suffix('s') {
        stem.to_string()
    } else {
        s
    }
}

/// The parameter `arg` fills in `key`'s request: a path parameter (the
/// inventory's `{param}` at the segment where the connector's path reads
/// `$args.<arg>`, with the static segment before it) or a query parameter
/// (`name: $args.<arg>` in the connector's `queryParams`).
fn param_of(sdl: &str, inventory: &Value, key: &str, field: &str, arg: &str) -> Option<ParamRef> {
    let text = crate::lint::root_field_text(sdl, "Query", field)?;
    let reads = Regex::new(&format!(r"\$args\.{}\b", regex::escape(arg))).unwrap();
    let conn_path = Regex::new(r#"\b(?:GET|POST|PUT|PATCH|DELETE|HEAD)\s*:\s*"([^"]+)""#)
        .unwrap()
        .captures(&text)
        .map(|m| m[1].split('?').next().unwrap_or("").to_string());
    let inv_path = inventory_op(inventory, key)
        .and_then(|o| get_str(o, "path"))
        .map(str::to_string);
    if let Some(conn_path) = &conn_path {
        let conn: Vec<&str> = conn_path.split('/').collect();
        let inv: Vec<&str> = inv_path
            .as_deref()
            .unwrap_or(conn_path)
            .split('/')
            .collect();
        for (i, c) in conn.iter().enumerate() {
            if !reads.is_match(c) {
                continue;
            }
            let name = inv
                .get(i)
                .and_then(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
                .map(str::to_string)
                .unwrap_or_else(|| arg.to_string());
            let resource = inv[..i.min(inv.len())]
                .iter()
                .rev()
                .find(|s| !s.is_empty() && !s.contains('{'))
                .map(|s| s.to_string());
            return Some(ParamRef { name, resource });
        }
    }
    let qp = Regex::new(&format!(
        r"(?m)^\s*([A-Za-z_][A-Za-z0-9_.\-]*)\s*:\s*\$args\.{}\b",
        regex::escape(arg)
    ))
    .unwrap();
    qp.captures(&text).map(|m| ParamRef {
        name: m[1].to_string(),
        resource: None,
    })
}

/// The entity a parameter names, and the field of it: `listingId` →
/// (`listing`, `id`); a one-word path parameter takes the entity from the
/// segment before it (`/services/{id}` → (`service`, `id`)). None when it
/// names no entity (a one-word query parameter).
fn entity_of(p: &ParamRef) -> Option<(String, String)> {
    let w = words(&p.name);
    if w.len() >= 2 {
        let (field, entity) = w.split_last()?;
        return Some((singular(&entity.join("")), norm(field)));
    }
    let resource = p.resource.as_deref()?;
    Some((singular(resource), norm(&p.name)))
}

/// The entity a type is: its name without the workspace's type prefix.
fn type_entity(type_name: &str, type_prefix: &str) -> String {
    let bare = type_name
        .strip_prefix(type_prefix)
        .map(|s| s.trim_start_matches('_'))
        .filter(|s| !s.is_empty())
        .unwrap_or(type_name);
    singular(bare)
}

/// The source and jq path for one required argument of `p`, or None.
/// First a `candidate_entity_link` fact for the parameter it fills, then
/// the field the parameter's entity names. Never `p`'s own response.
fn find_source<'s>(
    sources: &'s [Source],
    p: &Pending,
    arg: &str,
    ty: &Type,
    ctx: &Ctx,
) -> Option<(&'s Source, String)> {
    if ty.is_list() {
        return None;
    }
    let arg_ty = ty.inner_named_type().as_str();
    let usable = |s: &Source| s.op.as_deref() != Some(p.key.as_str());
    let param = param_of(ctx.sdl, ctx.inventory, &p.key, &p.field, arg)?;
    // 1. The inventory's link facts for this parameter: a list item first,
    // then the shallowest, then the earliest case.
    let mut linked: Option<(&Source, String, (u8, usize, usize))> = None;
    for link in ctx
        .links
        .iter()
        .filter(|l| l.operation == p.key && l.parameter == param.name)
    {
        for (order, s) in sources.iter().enumerate().filter(|(_, s)| usable(s)) {
            let Some(src_op) = s.op.as_deref().and_then(|k| inventory_op(ctx.inventory, k)) else {
                continue;
            };
            let Some(root_ref) = get(src_op, "response").and_then(|r| get_str(r, "shape_ref"))
            else {
                continue;
            };
            let link_steps = steps_of(&link.path);
            for prefix in paths_to_shape(
                ctx.shapes,
                crate::inventory::shape_name(root_ref),
                &link.shape,
            ) {
                let mut wire = prefix.clone();
                wire.extend(link_steps.iter().cloned());
                if let Some(path) = graphql_path(ctx.schema, s, &wire) {
                    if let Some(leaf) = s.leaves.iter().find(|l| l.path == path) {
                        let rank = (u8::from(!leaf.in_list), leaf.depth, order);
                        if compatible(arg_ty, &leaf.ty)
                            && linked.as_ref().map(|(_, _, r)| rank < *r).unwrap_or(true)
                        {
                            linked = Some((s, path, rank));
                        }
                    }
                }
            }
        }
    }
    if let Some((s, path, _)) = linked {
        return Some((s, path));
    }
    // 2. The field the parameter's entity names: on an item of that
    // entity's type, or spelled entity-and-field anywhere.
    let (entity, field) = entity_of(&param)?;
    let spelled = format!("{}{}", entity, field);
    let mut best: Option<(&Source, &Leaf, (u8, usize, usize))> = None;
    for (order, s) in sources.iter().enumerate().filter(|(_, s)| usable(s)) {
        for leaf in s.leaves.iter().filter(|l| compatible(arg_ty, &l.ty)) {
            let name = norm(&leaf.name);
            let on_entity = type_entity(&leaf.parent, ctx.type_prefix) == entity && name == field;
            if !(on_entity || name == spelled) {
                continue;
            }
            let rank = (u8::from(!leaf.in_list), leaf.depth, order);
            if best.as_ref().map(|(_, _, r)| rank < *r).unwrap_or(true) {
                best = Some((s, leaf, rank));
            }
        }
    }
    best.map(|(s, l, _)| (s, l.path.clone()))
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Prop(String),
    Item,
}

/// A path in the fields grammar (`data[]>owner>login`, `[]>id`) as steps.
fn steps_of(path: &str) -> Vec<Step> {
    let mut out = Vec::new();
    for part in path.split('>').filter(|p| !p.is_empty()) {
        if part == "[]" {
            out.push(Step::Item);
        } else if let Some(name) = part.strip_suffix("[]") {
            out.push(Step::Prop(name.to_string()));
            out.push(Step::Item);
        } else {
            out.push(Step::Prop(part.to_string()));
        }
    }
    out
}

/// Every wire path (bounded: four steps through `$ref`s) from shape `from`
/// to a place holding shape `to`; `[]` when `from` is `to`.
fn paths_to_shape(shapes: &Object, from: &str, to: &str) -> Vec<Vec<Step>> {
    let mut out = Vec::new();
    if from == to {
        out.push(Vec::new());
        return out;
    }
    fn walk(
        shapes: &Object,
        node: &Value,
        to: &str,
        path: &mut Vec<Step>,
        seen: &mut HashSet<String>,
        out: &mut Vec<Vec<Step>>,
    ) {
        if path.len() > 4 {
            return;
        }
        if let Some(r) = get_str(node, "$ref") {
            let name = crate::inventory::shape_name(r);
            if name == to {
                out.push(path.clone());
                return;
            }
            if !seen.insert(name.to_string()) {
                return;
            }
            if let Some(n) = shapes.get(name) {
                walk(shapes, n, to, path, seen, out);
            }
            seen.remove(name);
            return;
        }
        if let Some(items) = get(node, "items") {
            path.push(Step::Item);
            walk(shapes, items, to, path, seen, out);
            path.pop();
        }
        for (k, v) in get_obj(node, "properties").into_iter().flatten() {
            path.push(Step::Prop(k.clone()));
            walk(shapes, v, to, path, seen, out);
            path.pop();
        }
    }
    if let Some(root) = shapes.get(from) {
        let mut seen = HashSet::new();
        seen.insert(from.to_string());
        walk(shapes, root, to, &mut Vec::new(), &mut seen, &mut out);
    }
    out
}

/// The jq path in `source`'s response for a wire path from its response
/// root: each property is the field declared under its wire name or the
/// camelCased one. The first property may be skipped only when it is the
/// envelope selection.yaml names for the source's operation, which the
/// connector flattens away; any other property no type declares stops it.
fn graphql_path(schema: &Valid<Schema>, source: &Source, wire: &[Step]) -> Option<String> {
    let (root_field_name, root_key) = source.root.as_ref()?;
    let field = root_field(schema, "Query", root_field_name)
        .or_else(|| root_field(schema, "Mutation", root_field_name))?;
    let mut path = format!(".{}{}", seg("data"), seg(root_key));
    let mut ty: Type = field.ty.clone();
    for (i, step) in wire.iter().enumerate() {
        match step {
            Step::Item => {
                if !ty.is_list() {
                    return None;
                }
                path.push_str("[0]");
                ty = ty.item_type().clone();
            }
            Step::Prop(w) => {
                let named = ty.inner_named_type().as_str();
                let fields = match schema.types.get(named) {
                    Some(ExtendedType::Object(o)) if !ty.is_list() => Some(&o.fields),
                    Some(ExtendedType::Interface(it)) if !ty.is_list() => Some(&it.fields),
                    _ => None,
                };
                let found = fields.and_then(|fields| {
                    [w.clone(), crate::cmd::scaffold::camel_of(w)]
                        .into_iter()
                        .find_map(|c| fields.get(c.as_str()).map(|f| (c, f.ty.clone())))
                });
                match found {
                    Some((name, fty)) => {
                        path.push_str(&seg(&name));
                        ty = fty;
                    }
                    // The envelope selection.yaml names, which the
                    // connector flattens away: only as the first step.
                    None if i == 0 && source.envelope.as_deref() == Some(w.as_str()) => continue,
                    None => return None,
                }
            }
        }
    }
    Some(path)
}

/// The cycle `start` sits on in the "needs a value from" graph, if any.
fn cycle_through(start: &str, needs: &HashMap<String, BTreeSet<String>>) -> Option<Vec<String>> {
    fn dfs(
        at: &str,
        start: &str,
        needs: &HashMap<String, BTreeSet<String>>,
        path: &mut Vec<String>,
        seen: &mut HashSet<String>,
    ) -> bool {
        for next in needs.get(at).into_iter().flatten() {
            if next == start {
                path.push(next.clone());
                return true;
            }
            if seen.insert(next.clone()) {
                path.push(next.clone());
                if dfs(next, start, needs, path, seen) {
                    return true;
                }
                path.pop();
            }
        }
        false
    }
    let mut path = vec![start.to_string()];
    let mut seen = HashSet::new();
    if dfs(start, start, needs, &mut path, &mut seen) {
        Some(path)
    } else {
        None
    }
}

fn pascal(case: &str) -> String {
    case.split('_')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut c = s.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect::<String>(),
                None => String::new(),
            }
        })
        .collect()
}

fn render_document(
    case: &str,
    field: &str,
    vars: &[(String, String)],
    literals: &[String],
    body: Option<&str>,
) -> String {
    let decl = if vars.is_empty() {
        String::new()
    } else {
        format!(
            "({})",
            vars.iter()
                .map(|(a, t)| format!("${}: {}", a, t))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let passed: Vec<String> = vars
        .iter()
        .map(|(a, _)| format!("{}: ${}", a, a))
        .chain(literals.iter().cloned())
        .collect();
    let call = if passed.is_empty() {
        String::new()
    } else {
        format!("({})", passed.join(", "))
    };
    let selection = match body {
        Some(b) => format!(" {{\n{}  }}", indent_body(b)),
        None => String::new(),
    };
    format!(
        "{}query {}{} {{\n  {}{}{}\n}}\n",
        DOC_HEADER,
        pascal(case),
        decl,
        field,
        call,
        selection
    )
}

/// `selection_for`'s body is indented for depth 1 (two spaces); inside the
/// root field it needs one level more.
fn indent_body(body: &str) -> String {
    body.lines().map(|l| format!("  {}\n", l)).collect()
}

/// A case entry as a YAML sequence item at column 0.
fn case_item(d: &Drafted) -> String {
    let mut s = format!("- name: {}\n  safety: read\n", d.case);
    if !d.variables.is_empty() {
        s.push_str("  variables:\n");
        for (a, from, path) in &d.variables {
            s.push_str(&format!(
                "    {}:\n      from: {}\n      path: {}\n",
                a,
                from,
                Value::from(path.as_str())
            ));
        }
    }
    s
}

/// A whole `key:` block for a new file.
fn block(key: &str, items: &[String]) -> String {
    if items.is_empty() {
        return format!("{}: []\n", key);
    }
    let mut s = format!("{}:\n", key);
    for i in items {
        s.push_str(&reindent(i, 2));
    }
    s
}

fn reindent(item: &str, indent: usize) -> String {
    let pad = " ".repeat(indent);
    item.lines().map(|l| format!("{}{}\n", pad, l)).collect()
}

/// `text` with `items` appended to the top-level sequence `key`, every
/// other byte kept: after the block's last content line (a comment or
/// blank line between it and the next key stays where it is), at the
/// indentation its items already use; `key: []` becomes a block; a missing
/// key is added at the end. Refused: a key whose value is written inline
/// with entries, or a scalar.
fn splice(text: &str, key: &str, items: &[String]) -> Result<String, String> {
    if items.is_empty() {
        return Ok(text.to_string());
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let head = Regex::new(&format!(r"^{}\s*:(.*)$", regex::escape(key))).unwrap();
    let top_key = Regex::new(r"^[^\s#-][^:]*:").unwrap();
    let with_nl = |s: String| -> String {
        if nl == "\r\n" {
            s.replace('\n', "\r\n")
        } else {
            s
        }
    };
    let Some(at) = lines
        .iter()
        .position(|l| head.is_match(l.trim_end_matches(['\r', '\n'])))
    else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(nl);
        }
        out.push_str(&with_nl(block(key, items)));
        return Ok(out);
    };
    let line = lines[at].trim_end_matches(['\r', '\n']);
    let rest = head.captures(line).unwrap()[1].to_string();
    let (value, comment) = match rest.find(" #") {
        Some(i) => (rest[..i].trim().to_string(), rest[i..].to_string()),
        None if rest.trim_start().starts_with('#') => (String::new(), rest.clone()),
        None => (rest.trim().to_string(), String::new()),
    };
    let mut out = String::new();
    if value == "[]" || value == "null" || value == "~" {
        for l in &lines[..at] {
            out.push_str(l);
        }
        out.push_str(&format!("{}:{}{}", key, comment, nl));
        for i in items {
            out.push_str(&with_nl(reindent(i, 2)));
        }
        for l in &lines[at + 1..] {
            out.push_str(l);
        }
        return Ok(out);
    }
    if !value.is_empty() {
        return Err(format!(
            "`{}:` is written inline ({}); the drafter appends only to a block list",
            key, value
        ));
    }
    // The block: every line up to the next top-level key.
    let end = lines[at + 1..]
        .iter()
        .position(|l| {
            let t = l.trim_end_matches(['\r', '\n']);
            top_key.is_match(t)
        })
        .map(|p| at + 1 + p)
        .unwrap_or(lines.len());
    let content = |l: &str| {
        let t = l.trim();
        !t.is_empty() && !t.starts_with('#')
    };
    let last = (at + 1..end)
        .rev()
        .find(|&i| content(lines[i]))
        .unwrap_or(at);
    let indent = lines[at + 1..end]
        .iter()
        .find(|l| l.trim_start().starts_with("- ") || l.trim() == "-")
        .map(|l| l.len() - l.trim_start().len())
        .unwrap_or(2);
    for l in &lines[..=last] {
        out.push_str(l);
    }
    if !out.ends_with('\n') {
        out.push_str(nl);
    }
    for i in items {
        out.push_str(&with_nl(reindent(i, indent)));
    }
    for l in &lines[last + 1..] {
        out.push_str(l);
    }
    Ok(out)
}

/// The construct in a tests/live.yaml that a line-wise splice cannot extend
/// safely, named for the refusal: a document marker, a quoted top-level key,
/// a final block scalar with no trailing newline, a `#` inside a block
/// scalar.
fn splice_obstacle(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines
        .iter()
        .any(|l| l.trim_end() == "---" || l.trim_end() == "..." || l.starts_with("--- "))
    {
        return Some("a document marker (`---` or `...`)".to_string());
    }
    if lines.iter().any(|l| {
        Regex::new(r#"^["'](cases|exclusions)["']\s*:"#)
            .unwrap()
            .is_match(l)
    }) {
        return Some("a quoted key (`\"cases\":` or `\"exclusions\":`)".to_string());
    }
    let scalar = Regex::new(r":\s*[|>][-+0-9]*\s*(#.*)?$").unwrap();
    let mut inside: Option<usize> = None;
    let mut last_in_scalar = false;
    for l in &lines {
        let indent = l.len() - l.trim_start().len();
        match inside {
            Some(base) if l.trim().is_empty() || indent > base => {
                last_in_scalar = true;
                if l.contains('#') {
                    return Some("a `#` inside a block scalar".to_string());
                }
                continue;
            }
            _ => {
                inside = None;
                last_in_scalar = false;
            }
        }
        if scalar.is_match(l) {
            inside = Some(indent);
        }
    }
    if last_in_scalar && !text.ends_with('\n') {
        return Some("a final block scalar with no trailing newline".to_string());
    }
    None
}

// ── tests/ custody ────────────────────────────────────────────────────────────

/// Refuse a symbolic link at any component of `rel` (under `dir`) that
/// exists: tests/ is untrusted input, and a link there would take a write
/// outside the workspace.
fn refuse_link(dir: &Path, rel: &str) -> Result<(), String> {
    let mut cur = dir.to_path_buf();
    let mut shown = String::new();
    for part in rel.split('/') {
        cur.push(part);
        if !shown.is_empty() {
            shown.push('/');
        }
        shown.push_str(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!(
                    "{} is a symbolic link; the drafter reads and writes only real files and directories inside the workspace",
                    shown
                ))
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {}", shown, e)),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn nofollow(o: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    o.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
}

#[cfg(not(unix))]
fn nofollow(o: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    o
}

/// A file under tests/, read without following a link; None when absent.
fn read_nofollow(dir: &Path, rel: &str) -> Result<Option<String>, String> {
    refuse_link(dir, rel)?;
    match nofollow(std::fs::OpenOptions::new().read(true)).open(dir.join(rel)) {
        Ok(mut f) => {
            let meta = f.metadata().map_err(|e| e.to_string())?;
            if !meta.is_file() {
                return Err("not a regular file".to_string());
            }
            let mut s = String::new();
            std::io::Read::read_to_string(&mut f, &mut s).map_err(|e| e.to_string())?;
            Ok(Some(s))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Write the documents (each a new file) and then tests/live.yaml; on any
/// failure remove what this call created and put tests/live.yaml back.
/// The written paths, or a message saying what, if anything, is left.
fn write_all(
    dir: &Path,
    docs: &[(String, &str)],
    live: Option<&str>,
    live_before: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut created: Vec<String> = Vec::new();
    let mut live_touched = false;
    let result = (|| -> Result<(), String> {
        let needed: &[&str] = if docs.is_empty() {
            &["tests"]
        } else {
            &["tests", "tests/live"]
        };
        if live.is_none() && docs.is_empty() {
            return Ok(());
        }
        for d in needed {
            refuse_link(dir, d)?;
            let p = dir.join(d);
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(format!("{} is not a directory", d)),
                Err(_) => {
                    std::fs::create_dir(&p).map_err(|e| format!("{}: {}", d, e))?;
                    created_dirs.push(p);
                }
            }
        }
        for (rel, text) in docs {
            refuse_link(dir, rel)?;
            let mut f = nofollow(std::fs::OpenOptions::new().write(true).create_new(true))
                .open(dir.join(rel))
                .map_err(|e| format!("{}: {}", rel, e))?;
            created.push(rel.clone());
            f.write_all(text.as_bytes())
                .map_err(|e| format!("{}: {}", rel, e))?;
        }
        if let Some(text) = live {
            let rel = "tests/live.yaml";
            refuse_link(dir, rel)?;
            let mut o = std::fs::OpenOptions::new();
            o.write(true);
            if live_before.is_some() {
                o.truncate(true);
            } else {
                o.create_new(true);
            }
            let mut f = nofollow(&mut o)
                .open(dir.join(rel))
                .map_err(|e| format!("{}: {}", rel, e))?;
            live_touched = true;
            f.write_all(text.as_bytes())
                .map_err(|e| format!("{}: {}", rel, e))?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            let mut w = created.clone();
            if live.is_some() {
                w.push("tests/live.yaml".to_string());
            }
            Ok(w)
        }
        Err(e) => {
            let mut left: Vec<String> = Vec::new();
            if live_touched {
                let p = dir.join("tests/live.yaml");
                let undo = match live_before {
                    Some(before) => {
                        nofollow(std::fs::OpenOptions::new().write(true).truncate(true))
                            .open(&p)
                            .and_then(|mut f| f.write_all(before.as_bytes()))
                    }
                    None => std::fs::remove_file(&p),
                };
                if undo.is_err() {
                    left.push("tests/live.yaml".to_string());
                }
            }
            for rel in created.iter().rev() {
                if std::fs::remove_file(dir.join(rel)).is_err() {
                    left.push(rel.clone());
                }
            }
            for d in created_dirs.iter().rev() {
                if std::fs::remove_dir(d).is_err() {
                    left.push(d.display().to_string());
                }
            }
            Err(if left.is_empty() {
                format!(
                    "{}; rolled back: nothing this run created is left, and tests/live.yaml is as it was",
                    e
                )
            } else {
                format!(
                    "{}; the roll-back could not remove or restore: {}",
                    e,
                    left.join(", ")
                )
            })
        }
    }
}
