//! probe — one recorded, scrubbed request against the live API.
//!
//!   probe [workspace] --key "get:/deck/{deck_id}/draw/" --url URL
//!         [--method GET] [--header "Name: value"]... [--body JSON]
//!         [--auth-env NAME --auth-header "Authorization: Bearer {value}"]
//!         [--note TEXT] [--allow-write] [--allow-residual] [--dry-run] [--json]
//!
//! GET/HEAD only unless --allow-write; everything is scrubbed before it
//! touches disk; a residual secret-looking value refuses the write (exit 4),
//! and so, whatever the flags, does the credential surviving anywhere. The
//! credential is recorded as its `{$env.NAME}` template wherever it was sent
//! (a header keeps its scheme word, a query value is the template alone), as
//! `samples import` records it, so `fixtures` can match any test credential.
//! The request goes through curl so the container's proxy and CA apply:
//! `curl -q -K -`, the URL and every header in a config on curl's stdin, so
//! neither the credential nor a URL carrying it is on an argument list `ps`
//! shows, and no ~/.curlrc is read. A header that starts with `@` (curl
//! would read it from a file) or holds a line break is refused, exit 1.
//! Exit codes: 1 error · 2 write without --allow-write · 3 credential unset · 4 residual.

use crate::args::{Args, Flags};
use crate::json::{get, get_arr, get_str, obj, pretty};
use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::process::Command;

/// `get:/deck/{deck_id}/draw/` -> `get_deck_deck_id_draw`
pub fn sample_dir(key: &str) -> String {
    let lower = key.to_lowercase();
    let collapsed = Regex::new(r"[^a-z0-9]+")
        .unwrap()
        .replace_all(&lower, "_")
        .to_string();
    collapsed.trim_matches('_').to_string()
}

fn fail(msg: &str, code: i32) -> i32 {
    eprintln!("probe: {}", msg);
    code
}

/// The flags this verb accepts; dispatch refuses any other (ADR 0097).
pub const FLAGS: Flags = Flags {
    boolean: &["allow-write", "allow-residual", "dry-run", "json"],
    valued: &[
        "key",
        "url",
        "method",
        "header",
        "body",
        "auth-env",
        "auth-header",
        "note",
    ],
};

pub fn main(argv: &[String]) -> i32 {
    let args = Args::parse(argv, &FLAGS);
    let dir = Path::new(&args.dir()).to_path_buf();
    let (key, url) = match (args.get("key"), args.get("url")) {
        (Some(k), Some(u)) => (k.to_string(), u.to_string()),
        _ => {
            return fail(
                "usage: probe [workspace] --key <method:/path> --url <url> [options]",
                1,
            )
        }
    };
    if !Regex::new(r"^(get|put|post|delete|patch|head):/")
        .unwrap()
        .is_match(&key)
    {
        return fail(
            &format!("--key must be {{method}}:{{path}}, got {}", key),
            1,
        );
    }
    let method = args
        .get("method")
        .map(str::to_string)
        .unwrap_or_else(|| key.split(':').next().unwrap_or("").to_string())
        .to_uppercase();
    if !matches!(method.as_str(), "GET" | "HEAD") && !args.has("allow-write") {
        return fail(&format!("{} is a write; re-run with --allow-write only against a sandbox you are allowed to change", method), 2);
    }

    let mut headers: Vec<String> = args.all("header");
    let mut credential: Option<String> = None;
    let mut credential_value: Option<String> = None;
    if let Some(env_name) = args.get("auth-env") {
        let value = match std::env::var(env_name) {
            Ok(v) if !v.is_empty() => v,
            _ => return fail(&format!("environment variable {} is not set", env_name), 3),
        };
        let template = args
            .get("auth-header")
            .unwrap_or("Authorization: Bearer {value}");
        headers.push(template.replace("{value}", &value));
        credential = Some(env_name.to_string());
        credential_value = Some(value);
    }
    if !headers
        .iter()
        .any(|h| Regex::new(r"(?i)^accept:").unwrap().is_match(h))
    {
        headers.push("Accept: application/json".to_string());
    }

    let out_dir = std::env::temp_dir().join(format!("probe-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&out_dir);
    let body_file = out_dir.join("body");
    let head_file = out_dir.join("headers");
    // The URL and the headers (the credential's carrier) go to curl in a
    // config on its stdin, never on its argument list where `ps` shows
    // them; `-q` first, so a ~/.curlrc cannot add `trace` or `verbose`.
    // The body is no credential and stays an argument.
    let mut config = String::from("silent\nshow-error\nmax-time = 30\n");
    let mut cfg_line = |key: &str, value: &str| -> Result<(), String> {
        config.push_str(&format!("{} = {}\n", key, curl_config_quote(value)?));
        Ok(())
    };
    let config_ok: Result<(), String> = (|| {
        cfg_line("request", &method)?;
        cfg_line("url", &url)?;
        cfg_line("output", &body_file.to_string_lossy())?;
        cfg_line("dump-header", &head_file.to_string_lossy())?;
        cfg_line("write-out", "%{http_code}")?;
        for h in &headers {
            if h.starts_with('@') {
                return Err(
                    "a header may not start with @ (curl would read it from a file)".to_string(),
                );
            }
            cfg_line("header", h)?;
        }
        if args.get("body").is_some() {
            cfg_line("header", "Content-Type: application/json")?;
        }
        Ok(())
    })();
    if let Err(e) = config_ok {
        let _ = std::fs::remove_dir_all(&out_dir);
        return fail(&format!("the request cannot be written: {}", e), 1);
    }
    let mut curl_args: Vec<String> = vec!["-q".into(), "-K".into(), "-".into()];
    if let Some(b) = args.get("body") {
        curl_args.push("--data-binary".into());
        curl_args.push(b.to_string());
    }

    let secret = crate::scrub::Secret::new(credential.clone(), credential_value.clone());
    if args.has("dry-run") {
        let shown: Vec<String> = headers
            .iter()
            .map(|h| match (&credential, &credential_value) {
                (Some(c), Some(v)) if h.contains(v.as_str()) => {
                    h.replace(v.as_str(), &format!("{{$env.{}}}", c))
                }
                _ => h.clone(),
            })
            .collect();
        println!(
            "probe (dry run): {} {}\n  headers: {}",
            method,
            secret.redact(&url),
            shown.join(" | ")
        );
        return 0;
    }

    let started = crate::now_iso();
    let res = match run_curl(&curl_args, &config) {
        Ok(r) => r,
        Err(e) => return fail(&format!("curl failed: {}", e), 1),
    };
    if !res.status.success() {
        // curl's error can quote the URL, and a query credential is in it.
        return fail(
            &format!(
                "curl failed: {}",
                secret.redact(String::from_utf8_lossy(&res.stderr).trim())
            ),
            1,
        );
    }
    let status: i64 = String::from_utf8_lossy(&res.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    let raw_headers = std::fs::read_to_string(&head_file).unwrap_or_default();
    let content_type = Regex::new(r"(?im)^content-type:\s*(.+)$")
        .unwrap()
        .captures(&raw_headers)
        .map(|m| m[1].trim().to_string());
    let raw_body = std::fs::read_to_string(&body_file).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&out_dir);

    let (body, body_is_json) = if raw_body.trim().is_empty() {
        (Value::Null, false)
    } else {
        match crate::json::parse(&raw_body) {
            Ok(v) => (v, true),
            Err(_) => (Value::from(raw_body.clone()), false),
        }
    };

    // The credential becomes its variable wherever it was sent: a header
    // keeps its scheme word around the template (the structural scrub alone
    // would redact an `Authorization` value wholesale, and `fixtures` would
    // then demand the redaction marker), a query value is the template.
    // Everything else goes through the scrubber, the credential's spellings
    // included.
    let mut scrub = crate::scrub::Scrubbed::default();
    let url_out = scrub.url(&url, &secret);
    let request_headers: Vec<(String, String)> = headers
        .iter()
        .map(|h| {
            let (name, rest) = h.split_once(':').unwrap_or((h, ""));
            (name.trim().to_string(), rest.trim().to_string())
        })
        .collect();
    let headers_out = scrub.headers(request_headers, &secret, "$.request_headers");
    let body = scrub.value(&body, &secret, "$.body");
    let request_body = match args.get("body").map(crate::json::parse) {
        Some(Ok(b)) => scrub.value(&b, &secret, "$.request_body"),
        _ => Value::Null,
    };
    // The credential itself must not survive anywhere, whatever the flags.
    let written = crate::json::object(vec![
        ("url", Value::from(url_out.as_str())),
        ("headers", headers_out.clone()),
        ("request_body", request_body.clone()),
        ("body", body.clone()),
    ]);
    if secret.found_in(&pretty(&written)) {
        eprintln!(
            "probe: refusing to write — the value of {} survived scrubbing; nothing was written",
            credential.as_deref().unwrap_or("the credential")
        );
        return 4;
    }
    if !scrub.residual.is_empty() && !args.has("allow-residual") {
        eprintln!(
            "probe: refusing to write — {} value(s) still look like secrets after scrubbing:",
            scrub.residual.len()
        );
        for r in &scrub.residual {
            eprintln!("  {}: {}", r.path, r.sample);
        }
        eprintln!("probe: inspect them; re-run with --allow-residual if they are not credentials");
        return 4;
    }

    let mut scrub_info = crate::json::object(vec![
        ("replacements", Value::Object(scrub.replacements.clone())),
        (
            "credential",
            credential.clone().map(Value::from).unwrap_or(Value::Null),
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
    let sample = crate::json::object(vec![
        ("contract_version", Value::from(1)),
        ("operation", Value::from(key.as_str())),
        ("recorded_at", Value::from(started.as_str())),
        ("provenance", Value::from("probe")),
        (
            "request",
            crate::json::object(vec![
                ("method", Value::from(method.as_str())),
                ("url", Value::from(url_out.as_str())),
                ("headers", headers_out),
                ("body", request_body),
            ]),
        ),
        (
            "response",
            crate::json::object(vec![
                ("status", Value::from(status)),
                (
                    "content_type",
                    content_type.clone().map(Value::from).unwrap_or(Value::Null),
                ),
                ("body", body),
                ("json", Value::Bool(body_is_json)),
            ]),
        ),
        ("scrub", scrub_info),
        (
            "note",
            args.get("note").map(Value::from).unwrap_or(Value::Null),
        ),
    ]);

    let samples_rel = format!(".factory/samples/{}", sample_dir(&key));
    if let Err(e) = crate::factory_io::create_dir_all(&dir, &samples_rel) {
        return fail(&e.to_string(), 1);
    }
    let existing: Vec<u64> = crate::factory_io::read_dir(&dir, &samples_rel)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .strip_suffix(".json")
                        .and_then(|n| n.parse::<u64>().ok())
                })
                .collect()
        })
        .unwrap_or_default();
    let n = existing.iter().max().map(|m| m + 1).unwrap_or(1);
    let sample_rel = format!("{}/{}.json", samples_rel, n);
    let file = dir.join(&sample_rel);
    if let Err(e) = crate::factory_io::write_in_place(&dir, &sample_rel, pretty(&sample).as_bytes())
    {
        return fail(&e.to_string(), 1);
    }

    const SOURCES_LOCK: &str = ".factory/sources.lock.yaml";
    let mut lock = match crate::factory_io::read_to_string_optional(&dir, SOURCES_LOCK) {
        Ok(Some(text)) => crate::yaml::parse(&text).unwrap_or(Value::Object(obj())),
        Ok(None) => Value::Object(obj()),
        Err(e) => return fail(&e.to_string(), 1),
    };
    if lock.is_null() {
        lock = Value::Object(obj());
    }
    let origin = url::Url::parse(&url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|_| url.clone());
    let mut sources = get_arr(&lock, "sources").cloned().unwrap_or_default();
    let idx = sources.iter().position(|s| {
        get_str(s, "kind") == Some("probe")
            && get_str(s, "base_url") == Some(origin.as_str())
            && get_str(s, "credential") == credential.as_deref()
            // An entry with `cases` is `samples import`'s record of live
            // runs (ADR 0155); a hand probe keeps its own.
            && get(s, "cases").is_none()
    });
    let idx = match idx {
        Some(i) => i,
        None => {
            let mut entry = crate::json::object(vec![
                ("kind", Value::from("probe")),
                ("base_url", Value::from(origin.as_str())),
                ("retrieved_at", Value::from(started.as_str())),
                ("operations", Value::Array(vec![])),
            ]);
            if let Some(c) = &credential {
                crate::json::set(&mut entry, "credential", Value::from(c.as_str()));
            }
            sources.push(entry);
            sources.len() - 1
        }
    };
    crate::json::set(
        &mut sources[idx],
        "retrieved_at",
        Value::from(started.as_str()),
    );
    let mut ops = get_arr(&sources[idx], "operations")
        .cloned()
        .unwrap_or_default();
    if !ops.iter().any(|o| o.as_str() == Some(key.as_str())) {
        ops.push(Value::from(key.as_str()));
    }
    crate::json::set(&mut sources[idx], "operations", Value::Array(ops));
    crate::json::set(&mut lock, "sources", Value::Array(sources));
    let _ = crate::factory_io::write_in_place(
        &dir,
        SOURCES_LOCK,
        crate::yaml::stringify(&lock, 0).as_bytes(),
    );

    let summary = format!(
        "{} {} -> {} {}",
        method,
        secret.redact(&url_out),
        status,
        content_type.unwrap_or_default()
    )
    .trim()
    .to_string();
    let reps: Vec<String> = scrub
        .replacements
        .iter()
        .map(|(k, v)| format!("{}×{}", k, v))
        .collect();
    println!(
        "probe: {}\n  saved {}{}",
        summary,
        crate::json::relative(&dir, &file),
        if reps.is_empty() {
            String::new()
        } else {
            format!("  (scrubbed: {})", reps.join(", "))
        }
    );
    if args.has("json") {
        println!(
            "{}",
            crate::json::compact(
                get(&sample, "response")
                    .and_then(|r| crate::json::field(r, "body"))
                    .unwrap_or(&Value::Null)
            )
        );
    }
    0
}

/// `value` as a double-quoted curl config string: `\\` and `"` escaped, a
/// value holding a line break refused (no header or URL can carry one).
/// The same quoting `live-credential.sh`'s `live_cfg_quote` writes.
pub fn curl_config_quote(value: &str) -> Result<String, String> {
    if value.contains('\n') || value.contains('\r') {
        return Err("a header or the URL holds a line break".to_string());
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// curl with `config` on its stdin.
fn run_curl(args: &[String], config: &str) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    let mut child = Command::new("curl")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes())?;
    }
    child.wait_with_output()
}
