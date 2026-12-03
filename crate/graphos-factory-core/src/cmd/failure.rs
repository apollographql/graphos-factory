//! failure — the connector arguments a confirmed failure model asks for.
//!
//!   failure apply [workspace] --dry-run [--json]
//!
//! How a source reports a failed call is a judgement the user confirms in
//! `selection.yaml` (`defaults.failure`, and an operation's own `failure:`;
//! ADR 0141). The `isSuccess` and `errors` that implement it are not: they
//! follow from the model mechanically, and an agent writing them by hand got
//! them wrong (an error object read with a method that does not run on a
//! missing key, so every success failed). This prints them for the agent to
//! paste: the `@source`'s from `defaults.failure`, and a `@connect`'s for
//! each included operation whose own model differs. It never writes the
//! schema, which is edited span by span.
//!
//! Exit codes: 0 printed · 1 usage, an unreadable workspace, or a model that
//! is missing or not confirmed (confirm it with the user first) · 2 nothing
//! to print (an `http-status` model with no message, code or extension, and no
//! operation of its own).

use crate::args::{Args, Flags};
use crate::failure_model::{self, Model};
use crate::json::{get, get_obj, get_str, truthy};
use serde_json::{json, Value};
use std::path::Path;

pub const USAGE: &str = "usage: graphos-factory-core failure apply [workspace] --dry-run [--json]
  prints the isSuccess and errors the confirmed failure models ask for: the @source's, and each operation's own; never writes the schema";

/// The flags this verb accepts; dispatch refuses any other.
pub const APPLY_FLAGS: Flags = Flags {
    boolean: &["dry-run", "json"],
    valued: &[],
};

pub fn main(argv: &[String]) -> i32 {
    match argv.first().map(String::as_str) {
        Some("apply") => apply(&argv[1..]),
        Some("--help") | Some("-h") | Some("help") => {
            println!("{}", USAGE);
            0
        }
        _ => {
            eprintln!("failure: expected a subcommand (apply)");
            eprintln!("{}", USAGE);
            1
        }
    }
}

/// One printed target: where the arguments go and what they are.
struct Printed {
    at: String,
    model: String,
    is_success: Option<String>,
    errors: Option<String>,
}

fn apply(argv: &[String]) -> i32 {
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", USAGE);
        return 0;
    }
    let args = Args::parse(argv, &APPLY_FLAGS);
    if !args.has("dry-run") {
        eprintln!(
            "failure apply: this command prints the connector arguments and never writes the schema — pass --dry-run"
        );
        eprintln!("{}", USAGE);
        return 1;
    }
    let json_out = args.has("json");
    let dir = Path::new(&args.dir()).to_path_buf();
    let factory = |rel: &str| crate::factory_io::read_to_string(&dir, rel).map_err(String::from);
    let loaded = (|| -> Result<(Value, Value, Value, String, String), String> {
        let workspace = crate::yaml::parse(&factory(".factory/workspace.yaml")?)?;
        let selection = crate::yaml::parse(&crate::reconcile::read_selection(&dir)?)?;
        let inventory = crate::json::parse(&factory(".factory/inventory.json")?)?;
        let (schema_file, sdl) = crate::reconcile::read_schema_file(&dir, &workspace)?;
        Ok((workspace, selection, inventory, sdl, schema_file))
    })();
    let (workspace, selection, inventory, sdl, schema_file) = match loaded {
        Ok(v) => v,
        Err(e) => {
            eprintln!("failure apply: {}", e);
            return 1;
        }
    };
    // The API's title up to its first clause: "Slack Web API", not the
    // sentence some documents put there.
    let label = get(&inventory, "api")
        .and_then(|a| get_str(a, "title"))
        .or_else(|| get_str(&workspace, "service"))
        .unwrap_or("Vendor")
        .split([',', '(', ':', ';'])
        .next()
        .unwrap_or("Vendor")
        .trim()
        .to_string();
    let shapes = get_obj(&inventory, "shapes").cloned().unwrap_or_default();
    let operations: std::collections::HashMap<&str, &Value> =
        crate::json::get_arr(&inventory, "operations")
            .into_iter()
            .flatten()
            .filter_map(|o| get_str(o, "key").map(|k| (k, o)))
            .collect();
    let source = crate::graphql::directives(&sdl, "source")
        .into_iter()
        .find_map(|d| {
            regex::Regex::new(r#"\bname\s*:\s*"([^"]*)""#)
                .unwrap()
                .captures(&d.args)
                .map(|m| m[1].to_string())
        })
        .unwrap_or_else(|| "?".to_string());

    let mut refused: Vec<String> = Vec::new();
    let unconfirmed = |m: &Model, at: &str| -> Option<String> {
        (!m.confirmed).then(|| {
            format!(
                "{}: the failure model ({}) is `confirmed: false` — how a source reports a failed call is the user's judgement; confirm it before writing what it asks for",
                at,
                m.describe()
            )
        })
    };
    let Some(default) = failure_model::declared(&selection) else {
        eprintln!(
            "failure apply: selection.yaml has no defaults.failure — `graphos-factory-core selection draft --failure` proposes one; confirm it with the user"
        );
        return 1;
    };
    refused.extend(unconfirmed(&default, "defaults.failure"));
    // An extension the block writes itself, or the router does, would be
    // overwritten or would overwrite it.
    let mut misnamed: std::collections::BTreeSet<String> = Default::default();
    for model in std::iter::once(default.clone()).chain(
        get_obj(&selection, "operations")
            .into_iter()
            .flatten()
            .filter(|(_, e)| truthy(get(e, "include")))
            .filter_map(|(_, e)| get(e, "failure").and_then(Model::from_value)),
    ) {
        misnamed.extend(model.bad_extension_names().into_iter().map(str::to_string));
    }

    let mut printed: Vec<Printed> = Vec::new();
    let source_at = format!("@source(name: \"{}\")", source);
    let source_args = Printed {
        at: source_at.clone(),
        model: default.describe(),
        is_success: default.is_success(false, None),
        errors: default.errors_block(&label),
    };
    if source_args.is_success.is_some() || source_args.errors.is_some() {
        printed.push(source_args);
    }
    let field_prefix = get_str(&workspace, "field_prefix").unwrap_or("");
    for (key, entry) in get_obj(&selection, "operations").into_iter().flatten() {
        if !truthy(get(entry, "include")) {
            continue;
        }
        let own = get(entry, "failure").and_then(Model::from_value);
        let graphql = get(entry, "graphql");
        let root = match graphql.and_then(|g| get_str(g, "root")) {
            Some("mutation") => "Mutation",
            _ => "Query",
        };
        let name = graphql.and_then(|g| get_str(g, "name"));
        let field = match name {
            Some(n) => format!("{}.{}_{}", root, field_prefix, n),
            None => key.clone(),
        };
        let at = format!("the {} @connect ({})", field, key);
        // Where the operation's payload sits, from its connector's
        // selection: a failure signal beside a non-null payload is a
        // partial answer, so the operation needs its own isSuccess.
        let payload = name
            .and_then(|n| {
                crate::lint::root_field_text(&sdl, root, &format!("{}_{}", field_prefix, n))
            })
            .and_then(|t| crate::lint::connect_selection(&t))
            .and_then(|s| failure_model::payload_path(&s));
        let Some(own) = own else {
            if default.confirmed && default.signal.in_body() && default.partial {
                if let Some(p) = &payload {
                    printed.push(Printed {
                        at,
                        model: format!(
                            "{}, partial answers at {}",
                            default.describe(),
                            p.join(".")
                        ),
                        is_success: default.is_success(false, Some(p)),
                        errors: None,
                    });
                }
            }
            continue;
        };
        if let Some(r) = unconfirmed(&own, &at) {
            refused.push(r);
            continue;
        }
        // The @connect inherits the @source's errors block unless its own
        // model names a different message or code.
        let errors = (own.message != default.message
            || own.code != default.code
            || own.extensions != default.extensions)
            .then(|| own.errors_block(&label))
            .flatten();
        let model = match (&payload, own.signal.in_body() && own.partial) {
            (Some(p), true) => format!("{}, partial answers at {}", own.describe(), p.join(".")),
            _ => own.describe(),
        };
        printed.push(Printed {
            at,
            model,
            is_success: own.is_success(default.signal.in_body(), payload.as_deref()),
            errors,
        });
    }
    // A message or code path that crosses an array the source documents
    // without `[]` would map a list where a string belongs.
    let mut unmarked: std::collections::BTreeSet<(String, String)> = Default::default();
    for (key, entry) in get_obj(&selection, "operations").into_iter().flatten() {
        if !truthy(get(entry, "include")) {
            continue;
        }
        let (Some(op), Some(model)) = (
            operations.get(key.as_str()),
            failure_model::effective(&selection, key),
        ) else {
            continue;
        };
        for (_, path) in model.mapped_paths() {
            if let Some(fixed) =
                failure_model::unmarked_array_path(path, op, &shapes, model.signal.in_body())
            {
                unmarked.insert((path.to_string(), fixed));
            }
        }
    }
    // Nothing is printed then: a block that reads the path is wrong. Nor
    // under an unconfirmed default: the @source's arguments are its, and an
    // operation's own isSuccess depends on whether the @source reads a body.
    for name in &misnamed {
        refused.push(format!(
            "the failure model's extension `{}` is not allowed: name each extension with a GraphQL name other than {} (the block writes `vendorCode` and `httpStatus`, and the router `code`)",
            name,
            Model::RESERVED_EXTENSIONS
                .iter()
                .map(|n| format!("`{}`", n))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !unmarked.is_empty() || !misnamed.is_empty() || !default.confirmed {
        printed.clear();
    }
    for (path, fixed) in &unmarked {
        refused.push(format!(
            "`{}` crosses an array the source documents, so it would map a list; write `{}` in selection.yaml's failure model (the first item)",
            path, fixed
        ));
    }
    let code = if !refused.is_empty() {
        1
    } else if printed.is_empty() {
        2
    } else {
        0
    };
    if json_out {
        let report = json!({
            "file": schema_file,
            "dry_run": true,
            "printed": printed.iter().map(|p| json!({
                "at": p.at,
                "model": p.model,
                "is_success": p.is_success,
                "errors": p.errors,
            })).collect::<Vec<_>>(),
            "refused": refused,
        });
        println!("{}", crate::json::pretty(&report));
        return code;
    }
    for p in &printed {
        println!("# {} in {} — failure model {}", p.at, schema_file, p.model);
        match &p.is_success {
            Some(e) => println!("  isSuccess: \"{}\"", e),
            None => println!("  # no isSuccess: a non-2xx status is the failure"),
        }
        if let Some(e) = &p.errors {
            println!("  {}", e);
        }
    }
    for r in &refused {
        eprintln!("failure apply: refused {}", r);
    }
    if printed.is_empty() && refused.is_empty() {
        eprintln!(
            "failure apply: nothing to print — the model is http-status with no message or code, which the connector default already implements"
        );
    }
    code
}
