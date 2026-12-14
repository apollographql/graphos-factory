//! samples — upstream exchanges recorded during a live run, as samples.
//!
//!   samples import [workspace] --case NAME [--base URL] [--allow-residual] [--json]
//!   samples status [workspace] [--json]
//!   base-url [workspace]
//!
//! `import` reads a WireMock request journal (`GET /__admin/requests`) on
//! stdin. `live.sh --record` points the live schema's BASE_URL at a WireMock
//! that proxies every request to the real base URL, and pipes the journal of
//! each case straight in, so the credential the router sent is only ever in
//! memory (ADR 0155). Each exchange becomes `.factory/samples/<op>/<n>.json`
//! in `probe`'s sample format, scrubbed by `probe`'s scrubber, with
//! `provenance: live` and the case that made it; `infer` and `fixtures` read
//! it unchanged. Nothing is dropped silently: an exchange that matches no
//! operation, never reached the upstream, or whose body cannot be decoded is
//! reported and counted, and not written.
//!
//! Exit codes: 0 imported (whatever was saved, skipped or reported) · 1
//! error (not a journal, no inventory, a refused `.factory` path) · 4 a
//! value still looks like a secret after scrubbing, or the credential itself
//! survived: nothing of this case is written.
//!
//! The binary never touches the network: the journal arrives on stdin.

use crate::args::{Args, Flags};
use crate::json::{field, get, get_arr, get_obj, get_str, obj, pretty};
use crate::scrub::{Scrubbed, Secret};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::Path;

/// The flags `samples import` accepts; dispatch refuses any other (ADR 0097).
pub const IMPORT_FLAGS: Flags = Flags {
    boolean: &["allow-residual", "json"],
    valued: &["case", "base"],
};

/// The flags `samples status` accepts.
pub const STATUS_FLAGS: Flags = Flags {
    boolean: &["json"],
    valued: &[],
};

const SAMPLES_ROOT: &str = ".factory/samples";
const SOURCES_LOCK: &str = ".factory/sources.lock.yaml";
/// The first words of the 500 WireMock answers with when it could not reach
/// the proxied host: the journal records it as an ordinary matched exchange.
const TRANSPORT_FAILURE: &str = "Network failure trying to make a proxied request from WireMock";
/// Request headers that describe the hop to WireMock, not the request the
/// connector made: never stored.
const HOP_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "proxy-connection",
    "accept-encoding",
];

pub fn main(argv: &[String]) -> i32 {
    let (verb, rest) = match argv.split_first() {
        Some((v, r)) => (v.as_str(), r),
        None => {
            eprintln!("samples: expected a verb: import or status");
            return 1;
        }
    };
    match verb {
        "import" => import(rest),
        "status" => status(rest),
        other => {
            eprintln!(
                "samples: unknown verb {:?}; expected import or status",
                other
            );
            1
        }
    }
}

/// base-url [workspace]: the real base URL a live run sends to, and the
/// environment variable that overrides it, as `KEY=value` lines for the
/// calling shell to eval: `BASE_URL_VAR` (`<SERVICE>_BASE_URL`) and
/// `REAL_BASE_URL` (that variable when set, else template.yaml's BASE_URL
/// `test_default`) — the value `render` would put in the live schema.
pub fn base_url(argv: &[String]) -> i32 {
    let dir = argv
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| ".".to_string());
    match real_base(Path::new(&dir)) {
        Ok((var, url)) => {
            println!("BASE_URL_VAR={}", crate::render::sh_quote(&var));
            println!("REAL_BASE_URL={}", crate::render::sh_quote(&url));
            0
        }
        Err(e) => {
            eprintln!("base-url: {}", e);
            1
        }
    }
}

/// The override variable and the base URL `render` resolves for BASE_URL.
pub fn real_base(dir: &Path) -> Result<(String, String), String> {
    let workspace = crate::yaml::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/workspace.yaml",
    )?)?;
    let service = get_str(&workspace, "service")
        .ok_or("workspace.yaml has no service")?
        .to_string();
    let var = crate::render::env_override_name(&service, "BASE_URL");
    let template_file = dir.join("template.yaml");
    let template = if template_file.exists() {
        crate::yaml::parse_file(&template_file)?
    } else {
        Value::Null
    };
    let declared = get_arr(&template, "variables")
        .into_iter()
        .flatten()
        .find(|v| get_str(v, "name") == Some("BASE_URL"));
    let Some(declared) = declared else {
        return Err(
            "template.yaml declares no BASE_URL, so a live run cannot be pointed at a recording proxy"
                .to_string(),
        );
    };
    if let Ok(v) = std::env::var(&var) {
        if !v.trim().is_empty() {
            return Ok((var, trim_base(&v)));
        }
    }
    match get_str(declared, "test_default") {
        Some(d) if !d.trim().is_empty() => Ok((var, trim_base(d))),
        _ => Err(format!(
            "template.yaml gives BASE_URL no test_default and {} is not set",
            var
        )),
    }
}

/// A base URL without its trailing `/`: the one spelling WireMock's
/// `proxyBaseUrl` and the recorded URLs share. WireMock appends the request
/// path as sent, so `https://host/api/` + `/x` would reach the upstream as
/// `//x` while the sample said `/x`.
pub fn trim_base(base: &str) -> String {
    base.trim().trim_end_matches('/').to_string()
}

/// The environment variable AUTH_EXPR's `test_default` names, and its value
/// in this process when set.
fn credential(dir: &Path) -> (Option<String>, Option<String>) {
    let file = dir.join("template.yaml");
    let name = crate::yaml::parse_file(&file).ok().and_then(|t| {
        get_arr(&t, "variables")
            .into_iter()
            .flatten()
            .find(|v| get_str(v, "name") == Some("AUTH_EXPR"))
            .and_then(|v| crate::render::env_var_from_auth_expr(get_str(v, "test_default")))
    });
    let value = name
        .as_ref()
        .and_then(|n| std::env::var(n).ok())
        .filter(|v| !v.is_empty());
    (name, value)
}

// ── decoding ─────────────────────────────────────────────────────────────────

/// Standard base64 (RFC 4648, padded), whitespace ignored.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a') as u32 + 26),
            b'0'..=b'9' => Some((c - b'0') as u32 + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let trimmed: Vec<u8> = {
        let mut v = clean.clone();
        while v.last() == Some(&b'=') {
            v.pop();
        }
        v
    };
    if clean.len() - trimmed.len() > 2 || trimmed.len() % 4 == 1 {
        return Err("bodyAsBase64 is not valid base64".to_string());
    }
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    for chunk in trimmed.chunks(4) {
        let mut acc: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            let v = val(c).ok_or("bodyAsBase64 is not valid base64")?;
            acc |= v << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Ok(out)
}

/// Decompress a gzip body with the system's `gzip`, through pipes only.
fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("gzip")
        .arg("-dc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("a gzip body needs `gzip` to decode it: {}", e))?;
    let mut stdin = child.stdin.take().ok_or("gzip: no stdin")?;
    let data = bytes.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("gzip: {}", e))?;
    let _ = writer.join();
    if !out.status.success() {
        return Err(format!(
            "the gzip body does not decompress ({})",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// Decompress a brotli body.
fn unbrotli(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    brotli_decompressor::Decompressor::new(bytes, 4096)
        .read_to_end(&mut out)
        .map_err(|e| format!("the br body does not decompress ({})", e))?;
    Ok(out)
}

/// A header's value by case-insensitive name; a multi-valued header (a JSON
/// array in the journal) is joined with `, `.
fn header(headers: Option<&serde_json::Map<String, Value>>, name: &str) -> Option<String> {
    headers?
        .iter()
        .find_map(|(k, v)| k.eq_ignore_ascii_case(name).then(|| header_text(v)))
}

fn header_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::json::compact(i))
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => crate::json::compact(other),
    }
}

/// The bytes of a journal message body: `bodyAsBase64` when present (the
/// exact bytes), else `body`. `None` when the entry carries neither.
fn raw_body(message: &Value) -> Result<Option<Vec<u8>>, String> {
    if let Some(b64) = get_str(message, "bodyAsBase64") {
        return base64_decode(b64).map(Some);
    }
    Ok(get_str(message, "body").map(|s| s.as_bytes().to_vec()))
}

/// The response body as text, decoded per its Content-Encoding. `Err` is
/// why it cannot be stored: an encoding this does not decode, a body that
/// is not UTF-8, a body the journal does not hold or holds truncated.
fn response_text(response: &Value) -> Result<String, String> {
    let headers = get_obj(response, "headers");
    let encoding = header(headers, "content-encoding")
        .map(|e| e.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let declared_length =
        header(headers, "content-length").and_then(|l| l.trim().parse::<usize>().ok());
    let bytes = match raw_body(response)? {
        Some(b) => b,
        None => {
            if declared_length.unwrap_or(0) > 0 {
                return Err(format!(
                    "the journal holds no body for a response of {} byte(s)",
                    declared_length.unwrap_or(0)
                ));
            }
            Vec::new()
        }
    };
    if let Some(len) = declared_length {
        if bytes.len() != len {
            return Err(format!(
                "the journal holds {} byte(s) of a {}-byte body (Content-Length): truncated",
                bytes.len(),
                len
            ));
        }
    }
    let decoded = match encoding.as_str() {
        "" | "identity" => bytes,
        "gzip" | "x-gzip" | "br" => {
            if get_str(response, "bodyAsBase64").is_none() {
                return Err(format!(
                    "a {} body without bodyAsBase64 cannot be decoded",
                    encoding
                ));
            }
            if encoding == "br" {
                unbrotli(&bytes)?
            } else {
                gunzip(&bytes)?
            }
        }
        other => {
            return Err(format!(
                "Content-Encoding {} is not decoded; only gzip and br are",
                other
            ))
        }
    };
    String::from_utf8(decoded).map_err(|_| "the body is not UTF-8 text".to_string())
}

// ── import ───────────────────────────────────────────────────────────────────

#[derive(Debug)]
enum Outcome {
    Saved {
        op: String,
        file: String,
        replacements: Vec<String>,
    },
    Duplicate {
        op: String,
        of: String,
    },
    Unmatched(String),
    Transport(String),
    Undecodable {
        op: String,
        reason: String,
    },
    NotProxied,
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Outcome::Saved { .. } => "saved",
            Outcome::Duplicate { .. } => "duplicate",
            Outcome::Unmatched(_) => "unmatched",
            Outcome::Transport(_) => "transport-failure",
            Outcome::Undecodable { .. } => "undecodable",
            Outcome::NotProxied => "not-proxied",
        }
    }
}

struct Report {
    method: String,
    url: String,
    status: Option<i64>,
    outcome: Outcome,
}

/// A sample's identity: the request (method, URL, body, after scrubbing)
/// and a hash of the response (status and body). The same request answered
/// differently is a new sample: a changed upstream is what a recording is
/// for. The same request answered the same way is a duplicate.
fn identity(sample: &Value) -> String {
    use sha2::{Digest, Sha256};
    let request = get(sample, "request").cloned().unwrap_or(Value::Null);
    let response = get(sample, "response").cloned().unwrap_or(Value::Null);
    let answer = format!(
        "{} {}",
        crate::json::compact(field(&response, "status").unwrap_or(&Value::Null)),
        crate::json::compact(field(&response, "body").unwrap_or(&Value::Null))
    );
    let digest = Sha256::digest(answer.as_bytes());
    format!(
        "{} {} {} {:x}",
        get_str(&request, "method").unwrap_or(""),
        get_str(&request, "url").unwrap_or(""),
        crate::json::compact(field(&request, "body").unwrap_or(&Value::Null)),
        digest
    )
}

/// The samples already recorded for one operation directory: the next free
/// number and each existing sample's identity with its file.
fn existing_samples(dir: &Path, sub: &str) -> Result<(u64, Vec<(String, String)>), String> {
    let rel = format!("{}/{}", SAMPLES_ROOT, sub);
    if !crate::factory_io::is_dir(dir, &rel) {
        // A symlink here is refused now, before anything is written.
        if crate::factory_io::symlink_metadata(dir, &rel)?.is_some() {
            return Err(format!("{} exists and is not a directory", rel));
        }
        return Ok((1, Vec::new()));
    }
    let mut max = 0;
    let mut out = Vec::new();
    let mut names: Vec<String> = crate::factory_io::read_dir(dir, &rel)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    for name in names {
        let Some(n) = name
            .strip_suffix(".json")
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        max = max.max(n);
        let file = format!("{}/{}", rel, name);
        let text = crate::factory_io::read_to_string(dir, &file)?;
        if let Ok(sample) = crate::json::parse(&text) {
            out.push((identity(&sample), file));
        }
    }
    Ok((max + 1, out))
}

fn import(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &IMPORT_FLAGS);
    let dir = Path::new(&args.dir()).to_path_buf();
    let Some(case) = args.get("case").map(str::to_string) else {
        eprintln!("samples import: --case NAME is required: the live case that made the exchanges");
        return 1;
    };
    match run_import(&args, &dir, &case) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("samples import: {}", e);
            1
        }
    }
}

fn run_import(args: &Args, dir: &Path, case: &str) -> Result<i32, String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("reading the journal on stdin: {}", e))?;
    let journal = crate::json::parse(&text)
        .map_err(|e| format!("stdin is not a WireMock request journal: {}", e))?;
    let entries = get_arr(&journal, "requests")
        .ok_or("stdin is not a WireMock request journal (no `requests` array)")?
        .clone();
    let total = get(&journal, "meta")
        .and_then(|m| get(m, "total"))
        .and_then(Value::as_u64);

    let inventory = crate::json::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/inventory.json",
    )?)?;
    let selection = crate::factory_io::read_to_string_optional(dir, ".factory/selection.yaml")?
        .map(|t| crate::yaml::parse(&t))
        .transpose()?
        .unwrap_or(Value::Null);
    let declared: Vec<String> = get_obj(&selection, "operations")
        .into_iter()
        .flatten()
        .filter(|(_, e)| crate::json::truthy(get(e, "include")))
        .map(|(k, _)| k.clone())
        .collect();
    let declared: Vec<&str> = declared.iter().map(String::as_str).collect();

    let base = match args.get("base") {
        Some(b) => trim_base(b),
        None => real_base(dir)?.1,
    };
    let base_parsed = url::Url::parse(&base).map_err(|e| format!("--base {}: {}", base, e))?;
    let mut prefixes = crate::cmd::validate::base_path_prefixes(&inventory, dir);
    let own = base_parsed.path().trim_end_matches('/').to_string();
    if !own.is_empty() && !prefixes.contains(&own) {
        prefixes.push(own);
    }
    prefixes.sort_by_key(|p| std::cmp::Reverse(p.len()));

    let (cred_name, cred_value) = credential(dir);
    let secret = Secret::new(cred_name, cred_value);
    let started = crate::now_iso();
    let query_omitted = Regex::new(r"\?[^\s]*").unwrap();

    let mut existing: HashMap<String, (u64, Vec<(String, String)>)> = HashMap::new();
    let mut planned: Vec<(String, Value)> = Vec::new();
    let mut reports: Vec<Report> = Vec::new();
    let mut residuals: Vec<String> = Vec::new();

    // The journal lists the newest exchange first.
    for entry in entries.iter().rev() {
        let request = get(entry, "request").cloned().unwrap_or(Value::Null);
        let response = get(entry, "response").cloned().unwrap_or(Value::Null);
        let method = get_str(&request, "method").unwrap_or("").to_uppercase();
        let client_url = get_str(&request, "url").unwrap_or("").to_string();
        let status = get(&response, "status").and_then(Value::as_i64);
        let real_url = if client_url.starts_with('/') {
            format!("{}{}", base, client_url)
        } else {
            format!("{}/{}", base, client_url)
        };
        let mut scrub = Scrubbed::default();
        // Everything shown or kept goes through the scrubber first: a URL
        // can carry the credential in its query.
        let url_out = scrub.url(&real_url, &secret);
        let display = secret.redact(&url_out);
        let mut report = |outcome: Outcome| {
            reports.push(Report {
                method: method.clone(),
                url: display.clone(),
                status,
                outcome,
            })
        };

        let proxied = get(entry, "wasMatched").and_then(Value::as_bool) != Some(false)
            && get(entry, "responseDefinition")
                .and_then(|d| get_str(d, "proxyBaseUrl"))
                .is_some();
        if !proxied {
            report(Outcome::NotProxied);
            continue;
        }
        let body_text = response_text(&response);
        if let Ok(t) = &body_text {
            if status == Some(500) && t.starts_with(TRANSPORT_FAILURE) {
                // WireMock's text names the upstream URL, query included.
                let first = t.lines().next().unwrap_or("");
                let first = query_omitted.replace_all(first, "?<query omitted>");
                report(Outcome::Transport(secret.redact(&first)));
                continue;
            }
        }

        let Ok(parsed) = url::Url::parse(&real_url) else {
            report(Outcome::Unmatched(format!("{} is not a URL", display)));
            continue;
        };
        let query: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let client_path = client_url.split('?').next().unwrap_or("").to_string();
        let mut paths = vec![client_path];
        let stripped = crate::cmd::validate::strip_prefixes(parsed.path(), &prefixes);
        if !paths.contains(&stripped) {
            paths.push(stripped);
        }
        let mut matched: Option<String> = None;
        let mut problem: Option<String> = None;
        for p in &paths {
            match crate::conformance::find_operation_for_request(
                &inventory, &method, p, &query, &declared,
            ) {
                Ok(Some(op)) => {
                    matched = get_str(op, "key").map(str::to_string);
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    problem.get_or_insert(e);
                }
            }
        }
        let Some(op) = matched else {
            let why = problem.unwrap_or_else(|| {
                format!(
                    "no inventory operation matches {} {}",
                    method,
                    paths.join(" or ")
                )
            });
            report(Outcome::Unmatched(secret.redact(&why)));
            continue;
        };
        let body_text = match body_text {
            Ok(t) => t,
            Err(reason) => {
                report(Outcome::Undecodable { op, reason });
                continue;
            }
        };

        // Request headers, less the hop to WireMock.
        let request_headers: Vec<(String, String)> = get_obj(&request, "headers")
            .into_iter()
            .flatten()
            .filter(|(name, _)| !HOP_HEADERS.contains(&name.to_ascii_lowercase().as_str()))
            .map(|(name, value)| (name.clone(), header_text(value)))
            .collect();
        let form = header(get_obj(&request, "headers"), "content-type").is_some_and(|c| {
            c.to_ascii_lowercase()
                .contains("application/x-www-form-urlencoded")
        });
        let request_body = match raw_body(&request) {
            Ok(Some(b)) if !b.is_empty() => {
                let s = String::from_utf8_lossy(&b).to_string();
                if form {
                    // A form body, pair by pair, as a query string is.
                    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(s.as_bytes())
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect();
                    let pairs = scrub.pairs(pairs, &secret, "$.request_body");
                    let mut ser = url::form_urlencoded::Serializer::new(String::new());
                    for (k, v) in &pairs {
                        ser.append_pair(k, v);
                    }
                    Value::from(ser.finish())
                } else {
                    let v = crate::json::parse(&s).unwrap_or(Value::from(s));
                    scrub.value(&v, &secret, "$.request_body")
                }
            }
            _ => Value::Null,
        };
        let (body, body_is_json) = if body_text.trim().is_empty() {
            (Value::Null, false)
        } else {
            match crate::json::parse(&body_text) {
                Ok(v) => (v, true),
                Err(_) => (Value::from(body_text.clone()), false),
            }
        };
        let body = scrub.value(&body, &secret, "$.body");
        // The credential replaced by its variable.
        let headers_out = scrub.headers(request_headers, &secret, "$.request_headers");
        for r in &scrub.residual {
            residuals.push(format!("{} {}: {}: {}", method, display, r.path, r.sample));
        }
        let request_out = crate::json::object(vec![
            ("method", Value::from(method.as_str())),
            ("url", Value::from(url_out.as_str())),
            ("headers", headers_out),
            ("body", request_body),
        ]);

        let mut scrub_info = crate::json::object(vec![
            ("replacements", Value::Object(scrub.replacements.clone())),
            (
                "credential",
                secret.known_name().map(Value::from).unwrap_or(Value::Null),
            ),
        ]);
        if !scrub.residual.is_empty() {
            crate::json::set(
                &mut scrub_info,
                "residual_accepted",
                Value::Array(
                    scrub
                        .residual
                        .iter()
                        .map(|r| {
                            crate::json::object(vec![
                                ("path", Value::from(r.path.as_str())),
                                ("sample", Value::from(r.sample.as_str())),
                            ])
                        })
                        .collect(),
                ),
            );
        }
        let recorded_at = get_str(&request, "loggedDateString")
            .map(str::to_string)
            .unwrap_or_else(|| started.clone());
        let content_type = header(get_obj(&response, "headers"), "content-type");
        let sample = crate::json::object(vec![
            ("contract_version", Value::from(1)),
            ("operation", Value::from(op.as_str())),
            ("recorded_at", Value::from(recorded_at)),
            ("provenance", Value::from("live")),
            ("case", Value::from(case)),
            ("request", request_out),
            (
                "response",
                crate::json::object(vec![
                    ("status", status.map(Value::from).unwrap_or(Value::Null)),
                    (
                        "content_type",
                        content_type.map(Value::from).unwrap_or(Value::Null),
                    ),
                    ("body", body),
                    ("json", Value::Bool(body_is_json)),
                ]),
            ),
            ("scrub", scrub_info),
            ("note", Value::Null),
        ]);

        let sub = crate::cmd::probe::sample_dir(&op);
        if !existing.contains_key(&sub) {
            existing.insert(sub.clone(), existing_samples(dir, &sub)?);
        }
        let (next, seen) = existing.get_mut(&sub).expect("inserted above");
        let id = identity(&sample);
        if let Some((_, of)) = seen.iter().find(|(i, _)| *i == id) {
            report(Outcome::Duplicate { op, of: of.clone() });
            continue;
        }
        let file = format!("{}/{}/{}.json", SAMPLES_ROOT, sub, next);
        *next += 1;
        seen.push((id, file.clone()));
        let replacements: Vec<String> = scrub
            .replacements
            .iter()
            .map(|(k, v)| format!("{}×{}", k, v))
            .collect();
        planned.push((file.clone(), sample));
        report(Outcome::Saved {
            op,
            file,
            replacements,
        });
    }

    // Every refusal is decided before the first write.
    // The credential itself must not survive anywhere, in any spelling,
    // whatever the flags.
    let leaked: Vec<&str> = planned
        .iter()
        .filter(|(_, s)| secret.found_in(&pretty(s)))
        .map(|(f, _)| f.as_str())
        .collect();
    if !leaked.is_empty() {
        eprintln!(
            "samples import: refusing to write case {}'s samples — the value of {} survived scrubbing in {} sample(s); nothing was written",
            case,
            secret.known_name().unwrap_or("the credential"),
            leaked.len()
        );
        return Ok(4);
    }
    if !residuals.is_empty() && !args.has("allow-residual") {
        eprintln!(
            "samples import: refusing to write case {}'s samples — {} value(s) still look like secrets after scrubbing:",
            case,
            residuals.len()
        );
        for r in &residuals {
            eprintln!("  {}", r);
        }
        eprintln!("samples import: nothing was written; inspect them, and import again with --allow-residual only if they are not credentials");
        return Ok(4);
    }
    // Every destination, and the lock's new text, before the first write.
    for (file, _) in &planned {
        if crate::factory_io::symlink_metadata(dir, file)?.is_some() {
            return Err(format!("{} already exists; nothing was written", file));
        }
    }
    let lock_text = if planned.is_empty() {
        None
    } else {
        Some(lock_with_capture(
            dir,
            &base,
            secret.known_name(),
            case,
            &started,
            planned
                .iter()
                .filter_map(|(_, s)| get_str(s, "operation").map(str::to_string))
                .collect(),
        )?)
    };
    // Writes: the samples, then the lock. A write that fails (a full disk,
    // a file created since the check above) removes the samples this run
    // wrote, so a failure leaves nothing behind.
    let mut written: Vec<&str> = Vec::new();
    let mut write_all = || -> Result<(), String> {
        for (file, sample) in &planned {
            crate::factory_io::create_parent_dir(dir, file)?;
            crate::factory_io::create_new(dir, file, pretty(sample).as_bytes())?;
            written.push(file);
        }
        if let Some(text) = &lock_text {
            crate::factory_io::write_in_place(dir, SOURCES_LOCK, text.as_bytes())?;
        }
        Ok(())
    };
    if let Err(e) = write_all() {
        for file in &written {
            let _ = crate::factory_io::remove_file(dir, file);
        }
        return Err(format!("{}; the samples this run wrote were removed", e));
    }

    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for r in &reports {
        *counts.entry(r.outcome.label()).or_default() += 1;
    }
    let count = |k: &str| counts.get(k).copied().unwrap_or(0);
    let missing = total
        .map(|t| t.saturating_sub(entries.len() as u64))
        .unwrap_or(0);
    if args.has("json") {
        let rows: Vec<Value> = reports
            .iter()
            .map(|r| {
                let mut row = crate::json::object(vec![
                    ("outcome", Value::from(r.outcome.label())),
                    ("method", Value::from(r.method.as_str())),
                    ("url", Value::from(r.url.as_str())),
                    ("status", r.status.map(Value::from).unwrap_or(Value::Null)),
                ]);
                let (op, detail): (Option<&str>, Option<&str>) = match &r.outcome {
                    Outcome::Saved { op, file, .. } => (Some(op), Some(file)),
                    Outcome::Duplicate { op, of } => (Some(op), Some(of)),
                    Outcome::Unmatched(why) | Outcome::Transport(why) => (None, Some(why)),
                    Outcome::Undecodable { op, reason } => (Some(op), Some(reason)),
                    Outcome::NotProxied => (None, None),
                };
                crate::json::set(
                    &mut row,
                    "operation",
                    op.map(Value::from).unwrap_or(Value::Null),
                );
                crate::json::set(
                    &mut row,
                    "detail",
                    detail.map(Value::from).unwrap_or(Value::Null),
                );
                row
            })
            .collect();
        let mut summary = obj();
        for k in [
            "saved",
            "duplicate",
            "unmatched",
            "transport-failure",
            "undecodable",
            "not-proxied",
        ] {
            summary.insert(k.to_string(), Value::from(count(k)));
        }
        summary.insert("missing".to_string(), Value::from(missing));
        let text = pretty(&crate::json::object(vec![
            ("case", Value::from(case)),
            ("exchanges", Value::Array(rows)),
            ("counts", Value::Object(summary)),
        ]));
        println!("{}", secret.redact(&text));
        return Ok(0);
    }
    let mut out: Vec<String> = Vec::new();
    for r in &reports {
        let head = format!(
            "  {:<17} {} {} -> {}",
            r.outcome.label(),
            r.method,
            r.url,
            r.status
                .map(|s| s.to_string())
                .unwrap_or_else(|| "?".into())
        );
        let tail = match &r.outcome {
            Outcome::Saved {
                op,
                file,
                replacements,
            } => format!(
                "  {}  {}{}",
                op,
                file,
                if replacements.is_empty() {
                    String::new()
                } else {
                    format!("  (scrubbed: {})", replacements.join(", "))
                }
            ),
            Outcome::Duplicate { op, of } => {
                format!("  {}  same request and response as {}", op, of)
            }
            Outcome::Unmatched(why) => format!("  {}", why),
            Outcome::Transport(why) => format!("  the upstream was not reached: {}", why),
            Outcome::Undecodable { op, reason } => format!("  {}  {}", op, reason),
            Outcome::NotProxied => "  WireMock answered it without proxying it".to_string(),
        };
        out.push(format!("{}{}", head, tail));
    }
    if missing > 0 {
        out.push(format!(
            "  missing           the journal reports {} request(s) and returned {}: {} not imported",
            total.unwrap_or(0),
            entries.len(),
            missing
        ));
    }
    out.push(format!(
        "samples import: case {}: {} exchange(s): {} saved, {} duplicate, {} unmatched, {} transport failure(s), {} undecodable, {} not proxied{}",
        case,
        reports.len(),
        count("saved"),
        count("duplicate"),
        count("unmatched"),
        count("transport-failure"),
        count("undecodable"),
        count("not-proxied"),
        if missing > 0 {
            format!(", {} missing from the journal", missing)
        } else {
            String::new()
        }
    ));
    for line in out {
        // The last guard on what is printed: no spelling of the credential.
        println!("{}", secret.redact(&line));
    }
    Ok(0)
}

/// sources.lock.yaml's new text with the capture recorded as `probe`
/// records a probe: one `kind: probe` entry per base URL and credential,
/// here with the live `cases` that made its requests, which is what tells it
/// from a hand probe. Computed before anything is written.
fn lock_with_capture(
    dir: &Path,
    base: &str,
    credential: Option<&str>,
    case: &str,
    at: &str,
    operations: Vec<String>,
) -> Result<String, String> {
    let mut lock = match crate::factory_io::read_to_string_optional(dir, SOURCES_LOCK)? {
        Some(text) => crate::yaml::parse(&text).map_err(|e| format!("{}: {}", SOURCES_LOCK, e))?,
        None => Value::Null,
    };
    if lock.is_null() {
        lock = crate::json::object(vec![("contract_version", Value::from(1))]);
    }
    let mut sources = get_arr(&lock, "sources").cloned().unwrap_or_default();
    let idx = sources.iter().position(|s| {
        get_str(s, "kind") == Some("probe")
            && get_str(s, "base_url") == Some(base)
            && get_str(s, "credential") == credential
            && get(s, "cases").is_some()
    });
    let idx = match idx {
        Some(i) => i,
        None => {
            let mut entry = crate::json::object(vec![
                ("kind", Value::from("probe")),
                ("base_url", Value::from(base)),
                ("retrieved_at", Value::from(at)),
                ("operations", Value::Array(vec![])),
            ]);
            if let Some(c) = credential {
                crate::json::set(&mut entry, "credential", Value::from(c));
            }
            crate::json::set(&mut entry, "cases", Value::Array(vec![]));
            sources.push(entry);
            sources.len() - 1
        }
    };
    crate::json::set(&mut sources[idx], "retrieved_at", Value::from(at));
    let mut ops = get_arr(&sources[idx], "operations")
        .cloned()
        .unwrap_or_default();
    for op in operations {
        if !ops.iter().any(|o| o.as_str() == Some(op.as_str())) {
            ops.push(Value::from(op));
        }
    }
    crate::json::set(&mut sources[idx], "operations", Value::Array(ops));
    let mut cases = get_arr(&sources[idx], "cases").cloned().unwrap_or_default();
    if !cases.iter().any(|c| c.as_str() == Some(case)) {
        cases.push(Value::from(case));
    }
    crate::json::set(&mut sources[idx], "cases", Value::Array(cases));
    crate::json::set(&mut lock, "sources", Value::Array(sources));
    Ok(crate::yaml::stringify(&lock, 0))
}

// ── status ───────────────────────────────────────────────────────────────────

fn status(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &STATUS_FLAGS);
    let dir = Path::new(&args.dir()).to_path_buf();
    match run_status(&args, &dir) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("samples status: {}", e);
            1
        }
    }
}

fn run_status(args: &Args, dir: &Path) -> Result<i32, String> {
    let workspace = crate::yaml::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/workspace.yaml",
    )?)?;
    let selection = crate::yaml::parse(&crate::factory_io::read_to_string(
        dir,
        ".factory/selection.yaml",
    )?)?;
    let hints = crate::op_match::OpHints::from_selection(Some(&workspace), Some(&selection), None);
    let selected: Vec<String> = get_obj(&selection, "operations")
        .into_iter()
        .flatten()
        .filter(|(_, e)| crate::json::truthy(get(e, "include")))
        .map(|(k, _)| k.clone())
        .collect();

    // Every e2e stub, by file name.
    let mappings_dir = dir.join("tests").join("fixtures").join("mappings");
    let mut stubs: Vec<(String, Value)> = std::fs::read_dir(&mappings_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some((name, crate::json::parse(&text).ok()?))
        })
        .collect();
    stubs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rows: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let (mut with_samples, mut recorded, mut spec, mut none, mut pending) = (0, 0, 0, 0, 0);
    for key in &selected {
        let sub = crate::cmd::probe::sample_dir(key);
        let rel = format!("{}/{}", SAMPLES_ROOT, sub);
        let (mut total, mut live) = (0, 0);
        if crate::factory_io::is_dir(dir, &rel) {
            for e in crate::factory_io::read_dir(dir, &rel)?.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.ends_with(".json") {
                    continue;
                }
                total += 1;
                let text = crate::factory_io::read_to_string(dir, &format!("{}/{}", rel, name))?;
                if crate::json::parse(&text)
                    .ok()
                    .is_some_and(|s| get_str(&s, "provenance") == Some("live"))
                {
                    live += 1;
                }
            }
        }
        let prefix = format!("{}/", rel);
        let recorded_stubs: Vec<&str> = stubs
            .iter()
            .filter(|(_, m)| {
                get(m, "metadata")
                    .and_then(|md| get_str(md, "x-recorded-from"))
                    .is_some_and(|f| f.starts_with(&prefix))
            })
            .map(|(n, _)| n.as_str())
            .collect();
        let case_stubs: Vec<&str> = stubs
            .iter()
            .filter(|(n, _)| {
                let stem = n.trim_end_matches(".json");
                hints.for_case(stem).contains(&key.as_str())
            })
            .map(|(n, _)| n.as_str())
            .collect();
        let (stub, files) = if !recorded_stubs.is_empty() {
            recorded += 1;
            ("recorded", recorded_stubs)
        } else if !case_stubs.is_empty() {
            spec += 1;
            ("spec-derived", case_stubs)
        } else {
            none += 1;
            ("none", Vec::new())
        };
        if total > 0 {
            with_samples += 1;
            if stub != "recorded" {
                pending += 1;
            }
        }
        lines.push(format!(
            "  {:<12} {}  {} sample(s), {} from live{}",
            stub,
            key,
            total,
            live,
            if files.is_empty() {
                String::new()
            } else {
                format!("  ({})", files.join(", "))
            }
        ));
        rows.push(crate::json::object(vec![
            ("operation", Value::from(key.as_str())),
            ("samples", Value::from(total)),
            ("live_samples", Value::from(live)),
            ("stub", Value::from(stub)),
            (
                "stubs",
                Value::Array(files.iter().map(|f| Value::from(*f)).collect()),
            ),
        ]));
    }
    if args.has("json") {
        println!(
            "{}",
            pretty(&crate::json::object(vec![
                ("operations", Value::Array(rows)),
                (
                    "counts",
                    crate::json::object(vec![
                        ("selected", Value::from(selected.len())),
                        ("with_samples", Value::from(with_samples)),
                        ("recorded", Value::from(recorded)),
                        ("spec_derived", Value::from(spec)),
                        ("no_stub", Value::from(none)),
                    ]),
                ),
            ]))
        );
        return Ok(0);
    }
    println!(
        "samples: {} of {} selected operation(s) have a recorded sample; e2e stubs: {} recorded, {} spec-derived, {} none",
        with_samples,
        selected.len(),
        recorded,
        spec,
        none
    );
    for l in &lines {
        println!("{}", l);
    }
    if pending > 0 {
        let bin = crate::bin_name();
        println!(
            "next: {} operation(s) have samples but no recorded stub: `{} infer --update-inventory` (shapes from the samples), map each e2e case to a sample in .factory/recordings.yaml, then `{} fixtures` (recorded stubs)",
            pending, bin, bin
        );
    }
    Ok(0)
}
