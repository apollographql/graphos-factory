//! live-check — what `live.sh --check` needs from the workspace, read
//! offline: the one request that proves the credential, and a scrubbed
//! excerpt of whatever the API answered it.
//!
//!   live-check candidate [workspace]
//!   live-check excerpt [workspace] [--secret-env NAME]... [--max N]
//!
//! `candidate` prints `KEY=value` lines (and one bash array) for the
//! calling shell to eval:
//!
//!   CHECK_AUTH_VAR        the variable AUTH_EXPR names, empty when none
//!   BASE_URL_VAR          `<SERVICE>_BASE_URL`, the base URL override
//!   CHECK_BASE_URL        that variable when set, else BASE_URL's test_default
//!   CHECK_OPERATION       the selected GET the check sends, empty when none
//!   CHECK_METHOD          GET
//!   CHECK_URL             CHECK_BASE_URL + the operation's path
//!   CHECK_SECURITY        required | undocumented | anonymous: what the source
//!                         document says the operation needs
//!   CHECK_WHY_NONE        why no operation qualified, when CHECK_OPERATION is empty
//!   CHECK_CARRIER         header | query | none | unknown | unrenderable
//!   CHECK_CARRIER_NAME    the header's or query parameter's name
//!   CHECK_CARRIER_PREFIX  the text the schema writes before {{AUTH_EXPR}}
//!   CHECK_CARRIER_SUFFIX  and after it
//!   CHECK_HEADERS         the @source's other headers with a literal value
//!
//! The operation is the cheapest selected one that needs nothing from the
//! caller: method GET, no path parameter, no required parameter of any
//! kind, no request body. When the template names a credential, one the
//! source document marks as taking none (`security: []`) is passed over —
//! its 2xx would prove nothing — and one it marks as requiring a credential
//! ranks first. Then the fewest parameters, the fewest path segments, the
//! key. The credential's carrier is where
//! the schema puts `{{AUTH_EXPR}}`: an `@source` header (as `lint` and
//! `scaffold` read it), else a `?name={{AUTH_EXPR}}` query parameter in a
//! URL template. `none` means the template names no credential variable;
//! `unknown` means it names one the schema never sends where this can see;
//! `unrenderable` means the text around the placeholder holds another
//! expression this cannot evaluate.
//!
//! `excerpt` reads a response body on stdin and prints one line: the body
//! (compact JSON when it parses) scrubbed by the scrubber `probe` and
//! `samples import` use, with every spelling of the credential AUTH_EXPR
//! names and of each `--secret-env` variable's value redacted, cut to
//! `--max` characters (default 300). When a value still looks like a secret
//! after scrubbing, the excerpt is withheld and the line says so.
//!
//! Exit codes: 0 printed · 1 the workspace could not be read (the reason on
//! stderr). The binary never touches the network: curl sends the request.

use crate::args::{Args, Flags};
use crate::json::{get, get_arr, get_obj, get_str, truthy};
use crate::render::sh_quote;
use regex::Regex;
use serde_json::Value;
use std::io::Read;
use std::path::Path;

/// The flags `live-check candidate` accepts; dispatch refuses any other.
pub const CANDIDATE_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &[],
};

/// The flags `live-check excerpt` accepts.
pub const EXCERPT_FLAGS: Flags = Flags {
    boolean: &[],
    valued: &["secret-env", "max"],
};

pub const USAGE: &str = "usage: graphos-factory-core live-check <candidate|excerpt> …
  live-check candidate [workspace]
      the one request the live preflight sends, as KEY=value lines to eval:
      the cheapest selected GET with no required parameter, its URL from the
      real base, and the header or query parameter the credential travels in
  live-check excerpt [workspace] [--secret-env NAME]... [--max N]
      a response body on stdin -> one scrubbed line, at most N characters
      (default 300); the credential and each named variable's value redacted
";

/// The most of a response body `excerpt` reads.
const READ_CAP: u64 = 1 << 20;

pub fn main(argv: &[String]) -> i32 {
    let (verb, rest) = match argv.split_first() {
        Some((v, r)) => (v.as_str(), r),
        None => {
            eprintln!("live-check: expected a verb: candidate or excerpt");
            return 1;
        }
    };
    match verb {
        "candidate" => candidate(rest),
        "excerpt" => excerpt(rest),
        other => {
            eprintln!(
                "live-check: unknown verb {:?}; expected candidate or excerpt",
                other
            );
            1
        }
    }
}

/// The variable AUTH_EXPR's `test_default` names, when the template has one.
fn auth_var(dir: &Path) -> Result<Option<String>, String> {
    let file = dir.join("template.yaml");
    if !file.exists() {
        return Ok(None);
    }
    let template = crate::yaml::parse_file(&file)?;
    Ok(get_arr(&template, "variables")
        .into_iter()
        .flatten()
        .find(|v| get_str(v, "name") == Some("AUTH_EXPR"))
        .and_then(|v| crate::render::env_var_from_auth_expr(get_str(v, "test_default"))))
}

/// Where the credential travels, as the schema declares it.
#[derive(Debug, PartialEq)]
pub struct Carrier {
    pub kind: &'static str,
    pub name: String,
    pub prefix: String,
    pub suffix: String,
}

fn placeholder() -> Regex {
    Regex::new(r"\{\{\s*AUTH_EXPR\s*\}\}").unwrap()
}

/// Text holding an expression this cannot evaluate: another placeholder or
/// a Connectors `{$…}` / `{…}` interpolation.
fn has_expression(text: &str) -> bool {
    text.contains('{')
}

/// The `@source` headers, comments dropped: (name, value) in order. A
/// header propagated `from:` the client has no value and is left out.
pub fn source_headers(sdl: &str) -> Vec<(String, String)> {
    let Some(source) = crate::graphql::directives(sdl, "source").into_iter().next() else {
        return Vec::new();
    };
    let args = crate::reconcile::strip_comments(&source.args);
    let mut out: Vec<(usize, String, String)> = Vec::new();
    let name_value = Regex::new(r#"name:\s*"([^"]+)"\s*,?\s*value:\s*"([^"]*)""#).unwrap();
    let value_name = Regex::new(r#"value:\s*"([^"]*)"\s*,?\s*name:\s*"([^"]+)""#).unwrap();
    for m in name_value.captures_iter(&args) {
        out.push((
            m.get(0).unwrap().start(),
            m[1].to_string(),
            m[2].to_string(),
        ));
    }
    // An entry is written one way or the other; `}` between entries keeps
    // either pattern from spanning two.
    for m in value_name.captures_iter(&args) {
        out.push((
            m.get(0).unwrap().start(),
            m[2].to_string(),
            m[1].to_string(),
        ));
    }
    out.sort_by_key(|(at, _, _)| *at);
    out.into_iter().map(|(_, n, v)| (n, v)).collect()
}

/// The credential's carrier in `sdl`, given that the template names a
/// credential variable at all.
pub fn carrier(sdl: &str) -> Carrier {
    let ph = placeholder();
    for (name, value) in source_headers(sdl) {
        if let Some(m) = ph.find(&value) {
            let prefix = value[..m.start()].to_string();
            let suffix = value[m.end()..].to_string();
            let kind = if has_expression(&prefix) || has_expression(&suffix) {
                "unrenderable"
            } else {
                "header"
            };
            return Carrier {
                kind,
                name,
                prefix,
                suffix,
            };
        }
    }
    let code = crate::reconcile::strip_comments(sdl);
    let query = Regex::new(r"[?&]([A-Za-z0-9_.~\-\[\]]+)=\{\{\s*AUTH_EXPR\s*\}\}").unwrap();
    if let Some(m) = query.captures(&code) {
        return Carrier {
            kind: "query",
            name: m[1].to_string(),
            prefix: String::new(),
            suffix: String::new(),
        };
    }
    Carrier {
        kind: "unknown",
        name: String::new(),
        prefix: String::new(),
        suffix: String::new(),
    }
}

/// What the source document says an operation's security is: `required`
/// (every alternative names a scheme), `anonymous` (an empty requirement
/// list, or an empty alternative in it), or `undocumented` (neither the
/// operation nor the document declares one).
pub fn security_of(op: &Value, inventory: &Value) -> &'static str {
    let declared =
        get(op, "security").or_else(|| get(inventory, "api").and_then(|a| get(a, "security")));
    match declared.and_then(Value::as_array) {
        None => "undocumented",
        Some(alts) if alts.is_empty() => "anonymous",
        Some(alts)
            if alts
                .iter()
                .any(|a| a.as_object().is_some_and(|o| o.is_empty())) =>
        {
            "anonymous"
        }
        Some(_) => "required",
    }
}

/// The cheapest selected operation that needs nothing from the caller, with
/// its path and what the document says of its security, or why none
/// qualifies. With `needs_credential`, an operation the document says takes
/// no credential proves nothing about one and is passed over, and one it
/// says requires a credential ranks first.
pub fn cheapest_get(
    selection: &Value,
    inventory: &Value,
    needs_credential: bool,
) -> Result<(String, String, &'static str), String> {
    let included: Vec<(&String, &Value)> = get_obj(selection, "operations")
        .into_iter()
        .flatten()
        .filter(|(_, e)| truthy(get(e, "include")))
        .collect();
    if included.is_empty() {
        return Err("no operation is selected".to_string());
    }
    let mut best: Option<(u8, usize, usize, String, String, &'static str)> = None;
    let mut gets = 0;
    let mut anonymous = 0;
    let mut writes = 0;
    for op in get_arr(inventory, "operations").into_iter().flatten() {
        let Some(key) = get_str(op, "key") else {
            continue;
        };
        let Some((_, entry)) = included.iter().find(|(k, _)| k.as_str() == key) else {
            continue;
        };
        let method = get_str(op, "method").unwrap_or("").to_uppercase();
        if method != "GET" {
            continue;
        }
        gets += 1;
        // A GET the user selected as a Mutation, or one the inventory reads
        // as a write (`GET /deck/new/` creates a deck), is not sent to check
        // a credential: the check request must change nothing.
        let root = get(entry, "graphql").and_then(|g| get_str(g, "root"));
        if root == Some("mutation") || get_str(op, "semantics") == Some("write") {
            writes += 1;
            continue;
        }
        let path = get_str(op, "path").unwrap_or("");
        let params: Vec<&Value> = get_arr(op, "parameters").into_iter().flatten().collect();
        let needs_input = path.contains('{')
            || params.iter().any(|p| {
                get_str(p, "in") == Some("path")
                    || get(p, "required").and_then(Value::as_bool) == Some(true)
            })
            || get(op, "request_body").is_some_and(|b| !b.is_null());
        if needs_input {
            continue;
        }
        let security = security_of(op, inventory);
        if needs_credential && security == "anonymous" {
            anonymous += 1;
            continue;
        }
        let segments = path.split('/').filter(|s| !s.is_empty()).count();
        let first = u8::from(needs_credential && security != "required");
        let rank = (
            first,
            params.len(),
            segments,
            key.to_string(),
            path.to_string(),
            security,
        );
        if best.as_ref().is_none_or(|b| rank < *b) {
            best = Some(rank);
        }
    }
    match best {
        Some((_, _, _, key, path, security)) => Ok((key, path, security)),
        None if gets == 0 => Err("no selected operation is a GET".to_string()),
        None if writes == gets => Err(format!(
            "each of the {} selected GET operation(s) is selected as a Mutation or read by the inventory as a write, and the check request sends nothing that changes state",
            gets
        )),
        None if anonymous > 0 => Err(format!(
            "of the selected GET operations that need no input, the {} the source document marks as taking no credential cannot test one; the rest need a path parameter, a required parameter or a body",
            anonymous
        )),
        None if writes > 0 => Err(format!(
            "of the {} selected GET operation(s), {} are selected as a Mutation or read by the inventory as a write (never sent to check a credential), and the rest need a path parameter, a required parameter or a body",
            gets, writes
        )),
        None => Err(format!(
            "each of the {} selected GET operation(s) needs a path parameter, a required parameter or a body",
            gets
        )),
    }
}

fn candidate(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &CANDIDATE_FLAGS);
    let dir = std::path::PathBuf::from(args.dir());
    match candidate_lines(&dir) {
        Ok(lines) => {
            for l in lines {
                println!("{}", l);
            }
            0
        }
        Err(e) => {
            eprintln!("live-check: {}", e);
            1
        }
    }
}

fn candidate_lines(dir: &Path) -> Result<Vec<String>, String> {
    let workspace = crate::yaml::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/workspace.yaml",
    )?)?;
    let selection = crate::yaml::parse(&crate::reconcile::read_selection(dir)?)?;
    let inventory = crate::json::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/inventory.json",
    )?)?;
    let (_, sdl) = crate::reconcile::read_schema_file(dir, &workspace)?;
    let (base_var, base) = crate::cmd::samples::real_base(dir)?;
    let var = auth_var(dir)?;

    let mut out = vec![
        format!("CHECK_AUTH_VAR={}", sh_quote(var.as_deref().unwrap_or(""))),
        format!("BASE_URL_VAR={}", sh_quote(&base_var)),
        format!("CHECK_BASE_URL={}", sh_quote(&base)),
    ];
    match cheapest_get(&selection, &inventory, var.is_some()) {
        Ok((key, path, security)) => {
            out.push(format!("CHECK_OPERATION={}", sh_quote(&key)));
            out.push("CHECK_METHOD='GET'".to_string());
            out.push(format!(
                "CHECK_URL={}",
                sh_quote(&format!("{}{}", base, path))
            ));
            out.push(format!("CHECK_SECURITY={}", sh_quote(security)));
            out.push("CHECK_WHY_NONE=''".to_string());
        }
        Err(why) => {
            out.push("CHECK_OPERATION=''".to_string());
            out.push("CHECK_METHOD=''".to_string());
            out.push("CHECK_URL=''".to_string());
            out.push("CHECK_SECURITY=''".to_string());
            out.push(format!("CHECK_WHY_NONE={}", sh_quote(&why)));
        }
    }
    let c = if var.is_some() {
        carrier(&sdl)
    } else {
        Carrier {
            kind: "none",
            name: String::new(),
            prefix: String::new(),
            suffix: String::new(),
        }
    };
    out.push(format!("CHECK_CARRIER={}", sh_quote(c.kind)));
    out.push(format!("CHECK_CARRIER_NAME={}", sh_quote(&c.name)));
    out.push(format!("CHECK_CARRIER_PREFIX={}", sh_quote(&c.prefix)));
    out.push(format!("CHECK_CARRIER_SUFFIX={}", sh_quote(&c.suffix)));
    let ph = placeholder();
    let headers: Vec<String> = source_headers(&sdl)
        .into_iter()
        .filter(|(n, v)| {
            !ph.is_match(v)
                && !has_expression(v)
                && !(c.kind == "header" && n.eq_ignore_ascii_case(&c.name))
                && !v.contains('\n')
        })
        .map(|(n, v)| sh_quote(&format!("{}: {}", n, v)))
        .collect();
    out.push(format!("CHECK_HEADERS=({})", headers.join(" ")));
    Ok(out)
}

fn excerpt(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &EXCERPT_FLAGS);
    let dir = std::path::PathBuf::from(args.dir());
    let max: usize = match args.get("max").map(str::parse::<usize>) {
        None => 300,
        Some(Ok(n)) if n > 0 => n,
        Some(_) => {
            eprintln!("live-check excerpt: --max takes a positive number");
            return 1;
        }
    };
    let mut names: Vec<String> = args.all("secret-env");
    if let Ok(Some(v)) = auth_var(&dir) {
        names.insert(0, v);
    }
    let values: Vec<String> = names
        .iter()
        .filter_map(|n| std::env::var(n).ok())
        .filter(|v| !v.is_empty())
        .collect();
    let mut raw = Vec::new();
    if std::io::stdin()
        .take(READ_CAP)
        .read_to_end(&mut raw)
        .is_err()
    {
        eprintln!("live-check excerpt: could not read the body on stdin");
        return 1;
    }
    println!("{}", excerpt_of(&raw, &values, max));
    0
}

/// One scrubbed line of `raw`, every spelling of each value in `secrets`
/// redacted, at most `max` characters.
pub fn excerpt_of(raw: &[u8], secrets: &[String], max: usize) -> String {
    let text = String::from_utf8_lossy(raw).to_string();
    if text.trim().is_empty() {
        return "(empty body)".to_string();
    }
    let mut forms: Vec<String> = secrets
        .iter()
        .flat_map(|s| crate::scrub::spellings(s))
        .collect();
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    forms.dedup();
    let patterns: Vec<Regex> = forms
        .iter()
        .filter_map(|f| Regex::new(&regex::escape(f)).ok())
        .collect();
    let value = crate::json::parse(&text).unwrap_or_else(|_| Value::from(text.clone()));
    let scrubbed = crate::scrub::scrub(&value, &patterns, "$");
    if scrubbed.has_residual() {
        return format!(
            "(withheld: {} value(s) still look like a secret after scrubbing)",
            scrubbed.residual.len()
        );
    }
    let mut line = match &scrubbed.value {
        Value::String(s) => s.clone(),
        v => crate::json::compact(v),
    };
    for f in &forms {
        line = line.replace(f.as_str(), "<redacted>");
    }
    let line: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = line.trim();
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max).collect::<String>())
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sdl(source_body: &str) -> String {
        format!(
            "extend schema @link(url: \"https://specs.apollo.dev/connect/v0.4\", import: [\"@source\"])\n@source(\n  name: \"x\"\n  http: {{\n{}\n  }}\n)\ntype Query {{ a: Int }}\n",
            source_body
        )
    }

    #[test]
    fn the_carrier_is_the_header_or_query_parameter_the_schema_names() {
        let c = carrier(&sdl(
            "    baseURL: \"{{BASE_URL}}\"\n    headers: [\n      # { name: \"X-Old\", value: \"{{AUTH_EXPR}}\" }\n      { name: \"Accept\", value: \"application/json\" }\n      { value: \"Bearer {{ AUTH_EXPR }}!\", name: \"Authorization\" }\n    ]",
        ));
        assert_eq!(
            c,
            Carrier {
                kind: "header",
                name: "Authorization".into(),
                prefix: "Bearer ".into(),
                suffix: "!".into()
            }
        );
        let c = carrier(&sdl("    baseURL: \"{{BASE_URL}}?key={{AUTH_EXPR}}\""));
        assert_eq!((c.kind, c.name.as_str()), ("query", "key"));
        let c = carrier(&sdl(
            "    headers: [{ name: \"Authorization\", value: \"{$config.scheme} {{AUTH_EXPR}}\" }]",
        ));
        assert_eq!(c.kind, "unrenderable");
        let c = carrier(&sdl("    baseURL: \"{{BASE_URL}}\""));
        assert_eq!(c.kind, "unknown");
    }

    #[test]
    fn source_headers_keep_only_entries_with_a_value_in_order() {
        let h = source_headers(&sdl(
            "    headers: [\n      { name: \"A\", value: \"1\" }\n      { name: \"Fwd\", from: \"x-fwd\" }\n      { value: \"2\", name: \"B\" }\n    ]",
        ));
        assert_eq!(
            h,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "2".to_string())
            ]
        );
    }

    #[test]
    fn the_cheapest_get_needs_nothing_and_proves_the_credential_when_it_can() {
        let selection = json!({"operations": {
            "get:/a/b": {"include": true},
            "get:/z": {"include": true},
            "get:/open": {"include": true},
            "get:/x/{id}": {"include": true},
            "get:/q": {"include": true},
            "post:/p": {"include": true},
            "get:/unselected": {"include": false},
        }});
        let op = |key: &str, path: &str, params: Value, security: Option<Value>| {
            let mut o = json!({"key": key, "method": key.split(':').next().unwrap().to_uppercase(), "path": path, "parameters": params, "request_body": null});
            if let Some(s) = security {
                o["security"] = s;
            }
            o
        };
        let inventory = json!({
            "api": {"security": [{"Token": []}]},
            "operations": [
                op("get:/a/b", "/a/b", json!([]), None),
                op("get:/z", "/z", json!([{"name": "page", "in": "query", "required": false}]), None),
                op("get:/open", "/open", json!([]), Some(json!([]))),
                op("get:/x/{id}", "/x/{id}", json!([{"name": "id", "in": "path", "required": true}]), None),
                op("get:/q", "/q", json!([{"name": "q", "in": "query", "required": true}]), None),
                op("post:/p", "/p", json!([]), None),
                op("get:/unselected", "/u", json!([]), None),
            ]
        });
        // With a credential: the anonymous /open is passed over; /a/b has
        // fewer parameters than /z.
        assert_eq!(
            cheapest_get(&selection, &inventory, true).unwrap(),
            ("get:/a/b".to_string(), "/a/b".to_string(), "required")
        );
        // Without one, /open ranks by its own size.
        assert_eq!(
            cheapest_get(&selection, &inventory, false).unwrap().0,
            "get:/open"
        );
        let only_open =
            json!({"operations": {"get:/open": {"include": true}, "get:/q": {"include": true}}});
        let err = cheapest_get(&only_open, &inventory, true).unwrap_err();
        assert!(err.contains("marks as taking no credential"), "{}", err);
        let none = json!({"operations": {"post:/p": {"include": true}}});
        assert_eq!(
            cheapest_get(&none, &inventory, true).unwrap_err(),
            "no selected operation is a GET"
        );
    }

    #[test]
    fn the_excerpt_is_scrubbed_capped_and_withheld_when_a_secret_survives() {
        let secret = "s3cret/value+with=chars".to_string();
        let body = format!(
            r#"{{"message":"bad {}","enc":"{}","access_token":"abc"}}"#,
            secret,
            url::form_urlencoded::byte_serialize(secret.as_bytes()).collect::<String>()
        );
        let line = excerpt_of(body.as_bytes(), std::slice::from_ref(&secret), 300);
        assert!(!line.contains("s3cret"), "{}", line);
        assert!(line.contains("<redacted:access_token>"), "{}", line);
        assert_eq!(excerpt_of(b"abcdefghij", &[], 4), "abcd…");
        assert_eq!(excerpt_of(b"  \n", &[], 4), "(empty body)");
        assert_eq!(excerpt_of(b"line1\nline2", &[], 40), "line1 line2");
        // A whole value that looks like a token nobody named: withheld.
        assert_eq!(
            excerpt_of(br#"{"id":"zX9qL2mN8vB4cR7tY1uI6oP3aS5dF0gHjK2"}"#, &[], 300),
            "(withheld: 1 value(s) still look like a secret after scrubbing)"
        );
        let leaky = excerpt_of(
            br#"{"note":"ghp_abcdefghijklmnopqrstuvwxyz0123456789"}"#,
            &[],
            300,
        );
        assert!(!leaky.contains("ghp_abcdef"), "{}", leaky);
    }
}
