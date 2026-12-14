//! `samples import`, `samples status` and `base-url` (ADR 0155).
//!
//! `tests/fixtures/wiremock-journal/proxy.json` is a real `GET
//! /__admin/requests` from WireMock 3.13.2, captured 2026-11-16 with a
//! catch-all `proxyBaseUrl: http://127.0.0.1:18431/api/v1` stub in front of a
//! local server: five exchanges, newest first — a GET /version whose upstream
//! had been stopped (WireMock's 500 network failure), GET /user (an e-mail in
//! the body), a POST of an issue, GET /repos/search sent with
//! `Accept-Encoding: gzip` (so `body` is garbage and `bodyAsBase64` holds the
//! gzip bytes), and the first GET /version. The `Authorization` header holds
//! [`TOKEN`], a made-up value. Every other case below is that journal edited.

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const TOKEN: &str = "s3cretFixtureToken0123456789abcdefABCDEF";
const BASE: &str = "http://127.0.0.1:3000/api/v1";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn gitea_copy() -> tempfile::TempDir {
    let ws = tempfile::tempdir().unwrap();
    copy_dir(&repo().join("pilots/graphos/gitea"), ws.path());
    ws
}

fn journal() -> Value {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wiremock-journal/proxy.json"),
    )
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

/// The fixture's entry whose request URL is `url` and response status `status`.
fn entry(url: &str, status: i64) -> Value {
    journal()["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["request"]["url"] == url && e["response"]["status"] == status)
        .cloned()
        .unwrap()
}

/// A journal of `entries`, given newest first as WireMock lists them.
fn journal_of(entries: Vec<Value>) -> Value {
    let n = entries.len();
    json!({"requests": entries, "meta": {"total": n}})
}

/// A proxied 200 entry for `url` with a JSON `body`, built from the fixture's
/// GET /version.
fn json_entry(method: &str, url: &str, body: &Value) -> Value {
    let mut e = entry("/version", 200);
    let text = serde_json::to_string(body).unwrap();
    e["request"]["url"] = json!(url);
    e["request"]["method"] = json!(method);
    e["response"]["body"] = json!(text);
    e["response"]["bodyAsBase64"] = Value::Null;
    e["response"]["headers"]["Content-Length"] = json!(text.len().to_string());
    e
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn import(ws: &Path, journal: &Value, extra: &[&str], token: Option<&str>) -> Run {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"));
    cmd.args(["samples", "import"])
        .arg(ws)
        .args(extra)
        .env_remove("GITEA_BASE_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match token {
        Some(t) => cmd.env("GITEA_TOKEN", t),
        None => cmd.env_remove("GITEA_TOKEN"),
    };
    let mut child = cmd.spawn().unwrap();
    let text = serde_json::to_string(journal).unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn smoke(ws: &Path, journal: &Value) -> Run {
    import(
        ws,
        journal,
        &["--case", "smoke", "--base", BASE],
        Some(TOKEN),
    )
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn sample(ws: &Path, rel: &str) -> Value {
    read_json(&ws.join(".factory/samples").join(rel))
}

/// Every file under `dir`, as text where it is UTF-8.
fn all_text(dir: &Path) -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let p = entry.path();
        if entry.file_type().unwrap().is_dir() {
            out.push_str(&all_text(&p));
        } else if let Ok(t) = std::fs::read_to_string(&p) {
            out.push_str(&t);
        }
    }
    out
}

fn sample_files(ws: &Path) -> Vec<String> {
    let root = ws.join(".factory/samples");
    let mut out = Vec::new();
    if !root.exists() {
        return out;
    }
    for d in std::fs::read_dir(&root).unwrap().flatten() {
        for f in std::fs::read_dir(d.path()).unwrap().flatten() {
            out.push(format!(
                "{}/{}",
                d.file_name().to_string_lossy(),
                f.file_name().to_string_lossy()
            ));
        }
    }
    out.sort();
    out
}

#[test]
fn a_real_journal_becomes_scrubbed_samples_in_probes_format() {
    let ws = gitea_copy();
    let lock_before =
        std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap();
    let run = smoke(ws.path(), &journal());
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert_eq!(
        sample_files(ws.path()),
        [
            "get_repos_search/1.json",
            "get_user/1.json",
            "get_version/1.json",
            "post_repos_owner_repo_issues/1.json"
        ],
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("case smoke: 5 exchange(s): 4 saved, 0 duplicate, 0 unmatched, 1 transport failure(s), 0 undecodable, 0 not proxied"),
        "{}",
        run.stdout
    );

    // probe's sample format, with the live case named.
    let v = sample(ws.path(), "get_version/1.json");
    assert_eq!(v["contract_version"], 1);
    assert_eq!(v["operation"], "get:/version");
    assert_eq!(v["provenance"], "live");
    assert_eq!(v["case"], "smoke");
    assert_eq!(v["recorded_at"], "2026-11-16T20:07:06.77Z");
    assert_eq!(v["request"]["method"], "GET");
    assert_eq!(v["request"]["url"], format!("{}/version", BASE));
    assert_eq!(v["response"]["status"], 200);
    assert_eq!(v["response"]["body"], json!({"version": "1.25.0"}));
    assert_eq!(v["response"]["json"], true);
    assert_eq!(v["scrub"]["credential"], "GITEA_TOKEN");
    // The credential is the variable, so fixtures writes a credential matcher.
    assert_eq!(
        v["request"]["headers"]["Authorization"],
        "token {$env.GITEA_TOKEN}"
    );
    // The hop to WireMock is not part of the request.
    assert!(v["request"]["headers"].get("Host").is_none(), "{}", v);

    // gzip: decoded from bodyAsBase64, not the garbage in `body`.
    let s = sample(ws.path(), "get_repos_search/1.json");
    assert_eq!(
        s["response"]["body"],
        json!({"ok": true, "data": [{"id": 1, "full_name": "fixture/fixture-repo"}]})
    );
    assert_eq!(
        s["request"]["url"],
        format!("{}/repos/search?q=fixture&limit=5", BASE)
    );
    // An e-mail in the body is replaced.
    let u = sample(ws.path(), "get_user/1.json");
    assert_eq!(u["response"]["body"]["email"], "person1@example.test");
    // A write's request body is kept, as JSON.
    let p = sample(ws.path(), "post_repos_owner_repo_issues/1.json");
    assert_eq!(
        p["request"]["body"],
        json!({"title": "Live smoke", "body": "x"})
    );
    assert_eq!(p["response"]["status"], 201);

    // The credential is in no file and no output.
    assert!(!all_text(ws.path()).contains(TOKEN));
    assert!(!run.stdout.contains(TOKEN) && !run.stderr.contains(TOKEN));

    // sources.lock.yaml: one probe entry naming the case, the rest the same
    // (re-serialized, as probe re-serializes it).
    let lock = std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap();
    let before = graphos_factory_core::yaml::parse(&lock_before).unwrap();
    let after = graphos_factory_core::yaml::parse(&lock).unwrap();
    let mut sources = after["sources"].as_array().unwrap().clone();
    let added = sources.pop().unwrap();
    assert_eq!(Value::Array(sources), before["sources"]);
    let mut retrieved = added.clone();
    retrieved.as_object_mut().unwrap().remove("retrieved_at");
    assert_eq!(
        retrieved,
        json!({
            "kind": "probe",
            "base_url": BASE,
            "operations": ["get:/version", "get:/repos/search", "post:/repos/{owner}/{repo}/issues", "get:/user"],
            "credential": "GITEA_TOKEN",
            "cases": ["smoke"],
        })
    );
}

/// A hand probe of the same base and credential keeps its own lock entry:
/// the one with `cases` is the live runs'.
#[test]
fn a_recording_and_a_hand_probe_keep_separate_lock_entries() {
    let ws = gitea_copy();
    let lock_rel = ws.path().join(".factory/sources.lock.yaml");
    let mut lock = std::fs::read_to_string(&lock_rel).unwrap();
    lock.push_str("  - kind: probe\n    base_url: \"http://127.0.0.1:3000/api/v1\"\n    retrieved_at: 2026-09-09T10:00:00Z\n    operations: [\"get:/users/{username}\"]\n    credential: GITEA_TOKEN\n");
    std::fs::write(&lock_rel, lock).unwrap();
    assert_eq!(
        smoke(ws.path(), &journal_of(vec![entry("/version", 200)])).code,
        Some(0)
    );
    assert_eq!(
        smoke(ws.path(), &journal_of(vec![entry("/user", 200)])).code,
        Some(0)
    );
    let after =
        graphos_factory_core::yaml::parse(&std::fs::read_to_string(&lock_rel).unwrap()).unwrap();
    let probes: Vec<&Value> = after["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == "probe")
        .collect();
    assert_eq!(probes.len(), 2, "{:?}", probes);
    assert_eq!(probes[0]["operations"], json!(["get:/users/{username}"]));
    assert!(probes[0].get("cases").is_none());
    assert_eq!(
        probes[1]["operations"],
        json!(["get:/version", "get:/user"])
    );
    assert_eq!(probes[1]["cases"], json!(["smoke"]));
}

/// WireMock's 500 when the upstream is unreachable looks like any matched
/// exchange in the journal; it must never become a sample of the API.
#[test]
fn a_network_failure_is_reported_never_saved() {
    let ws = gitea_copy();
    let run = smoke(ws.path(), &journal_of(vec![entry("/version", 500)]));
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout.contains("transport-failure GET http://127.0.0.1:3000/api/v1/version -> 500  the upstream was not reached: Network failure trying to make a proxied request from WireMock to"),
        "{}",
        run.stdout
    );
    assert!(sample_files(ws.path()).is_empty());
    let lock = std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap();
    assert!(!lock.contains("cases:"), "{}", lock);
}

/// The journal lists the newest exchange first; samples are numbered in the
/// order the run made them.
#[test]
fn samples_are_numbered_oldest_first() {
    let ws = gitea_copy();
    let mut newest = entry("/version", 200);
    newest["request"]["url"] = json!("/version?second=1");
    let oldest = entry("/version", 200);
    let run = smoke(ws.path(), &journal_of(vec![newest, oldest]));
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(
        sample(ws.path(), "get_version/1.json")["request"]["url"],
        format!("{}/version", BASE)
    );
    assert_eq!(
        sample(ws.path(), "get_version/2.json")["request"]["url"],
        format!("{}/version?second=1", BASE)
    );
}

#[test]
fn an_exchange_matching_no_operation_is_counted_not_dropped() {
    let ws = gitea_copy();
    let run = smoke(
        ws.path(),
        &journal_of(vec![
            json_entry("GET", "/no/such/endpoint", &json!({"a": 1})),
            entry("/version", 200),
        ]),
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout.contains(
            "unmatched         GET http://127.0.0.1:3000/api/v1/no/such/endpoint -> 200  no inventory operation matches GET /no/such/endpoint"
        ),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("1 saved, 0 duplicate, 1 unmatched"),
        "{}",
        run.stdout
    );
    assert_eq!(sample_files(ws.path()), ["get_version/1.json"]);
}

/// Without the credential in the environment the header is still redacted,
/// structurally, and the value is in no file.
#[test]
fn the_authorization_header_is_scrubbed_without_the_credential_at_hand() {
    let ws = gitea_copy();
    let run = import(
        ws.path(),
        &journal_of(vec![entry("/version", 200)]),
        &["--case", "smoke", "--base", BASE],
        None,
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let v = sample(ws.path(), "get_version/1.json");
    assert_eq!(
        v["request"]["headers"]["Authorization"],
        "<redacted:authorization>"
    );
    assert_eq!(v["scrub"]["replacements"]["key:authorization"], 1);
    assert_eq!(v["scrub"]["credential"], Value::Null);
    assert!(!all_text(ws.path()).contains(TOKEN));
}

/// Secret-looking values in a body go the way probe sends them: a sensitive
/// key's value, a known token shape, and the credential itself echoed back.
#[test]
fn secret_looking_body_values_are_scrubbed() {
    let ws = gitea_copy();
    let body = json!({
        "login": "fixture",
        "access_token": "short-but-named",
        "note": "use ghp_abcdefghijklmnopqrstuvwxyz0123 to push",
        "echo": format!("token {}", TOKEN),
    });
    let run = smoke(
        ws.path(),
        &journal_of(vec![json_entry("GET", "/user", &body)]),
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let u = sample(ws.path(), "get_user/1.json");
    assert_eq!(
        u["response"]["body"]["access_token"],
        "<redacted:access_token>"
    );
    assert_eq!(
        u["response"]["body"]["note"],
        "use <redacted:github-token> to push"
    );
    assert_eq!(u["response"]["body"]["echo"], "token <redacted>");
    // Counted under a name, never under the pattern (the credential itself).
    assert_eq!(u["scrub"]["replacements"]["credential"], 1);
    assert_eq!(u["response"]["body"]["login"], "fixture");
    assert!(!all_text(ws.path()).contains(TOKEN));
}

/// A value that still looks like a secret refuses the whole case, exactly as
/// probe refuses its one write: exit 4, nothing written, the lock untouched.
#[test]
fn a_residual_secret_refuses_the_case_and_writes_nothing() {
    let ws = gitea_copy();
    let lock_before =
        std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap();
    let residual = json!({"login": "fixture", "opaque": "Zq8xLm2pQ7vR4tY9wK3nB6cF1hJ5dS0aE"});
    let j = journal_of(vec![
        json_entry("GET", "/user", &residual),
        entry("/version", 200),
    ]);
    let run = smoke(ws.path(), &j);
    assert_eq!(run.code, Some(4), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("refusing to write case smoke's samples — 1 value(s) still look like secrets after scrubbing"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("$.body.opaque: Zq8xLm…S0aE (33 chars)"),
        "{}",
        run.stderr
    );
    assert!(
        sample_files(ws.path()).is_empty(),
        "{:?}",
        sample_files(ws.path())
    );
    assert_eq!(
        std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap(),
        lock_before
    );

    // --allow-residual writes it, and the sample says what was accepted.
    let run = import(
        ws.path(),
        &j,
        &["--case", "smoke", "--base", BASE, "--allow-residual"],
        Some(TOKEN),
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let u = sample(ws.path(), "get_user/1.json");
    assert_eq!(u["scrub"]["residual_accepted"][0]["path"], "$.body.opaque");
}

#[test]
fn an_encoding_other_than_gzip_or_br_or_a_truncated_body_is_undecodable() {
    let ws = gitea_copy();
    let mut br = entry("/repos/search?q=fixture&limit=5", 200);
    br["response"]["headers"]["Content-Encoding"] = json!("zstd");
    let mut short = entry("/version", 200);
    short["response"]["headers"]["Content-Length"] = json!("4096");
    let run = smoke(ws.path(), &journal_of(vec![br, short]));
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout.contains(
            "get:/repos/search  Content-Encoding zstd is not decoded; only gzip and br are"
        ),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("get:/version  the journal holds 21 byte(s) of a 4096-byte body (Content-Length): truncated"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("2 undecodable"), "{}", run.stdout);
    assert!(sample_files(ws.path()).is_empty());
}

#[test]
fn an_exchange_wiremock_did_not_proxy_is_not_a_sample() {
    let ws = gitea_copy();
    let mut e = entry("/version", 200);
    e["wasMatched"] = json!(false);
    let mut stubbed = entry("/version", 200);
    stubbed["responseDefinition"] = json!({"status": 200, "body": "{}"});
    let run = smoke(ws.path(), &journal_of(vec![e, stubbed]));
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(run.stdout.contains("2 not proxied"), "{}", run.stdout);
    assert!(sample_files(ws.path()).is_empty());
}

#[test]
fn a_request_already_recorded_is_skipped() {
    let ws = gitea_copy();
    assert_eq!(smoke(ws.path(), &journal()).code, Some(0));
    let before = sample_files(ws.path());
    let run = smoke(ws.path(), &journal());
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout.contains("0 saved, 4 duplicate"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("duplicate         GET http://127.0.0.1:3000/api/v1/version -> 200  get:/version  same request and response as .factory/samples/get_version/1.json"),
        "{}",
        run.stdout
    );
    assert_eq!(sample_files(ws.path()), before);
    // A second request of the same operation in one journal is kept apart
    // from its exact repeat.
    let mut other = entry("/version", 200);
    other["request"]["url"] = json!("/version?x=1");
    let run = smoke(
        ws.path(),
        &journal_of(vec![other.clone(), other, entry("/version", 200)]),
    );
    assert!(
        run.stdout.contains("1 saved, 2 duplicate"),
        "{}",
        run.stdout
    );
    assert!(sample_files(ws.path()).contains(&"get_version/2.json".to_string()));
}

/// The journal holds the URL as sent to WireMock; the real URL is the base,
/// path included, plus that. A base with a trailing slash does not double
/// it, and a base without the API's path still matches when the connector
/// carries the path itself.
#[test]
fn a_base_url_carrying_a_path_is_rebuilt_and_matched() {
    let ws = gitea_copy();
    let run = import(
        ws.path(),
        &journal_of(vec![entry("/version", 200)]),
        &[
            "--case",
            "smoke",
            "--base",
            "https://gitea.example.test/api/v1/",
        ],
        Some(TOKEN),
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(
        sample(ws.path(), "get_version/1.json")["request"]["url"],
        "https://gitea.example.test/api/v1/version"
    );

    let ws = gitea_copy();
    let mut e = entry("/repos/search?q=fixture&limit=5", 200);
    e["request"]["url"] = json!("/api/v1/repos/search?q=fixture&limit=5");
    let run = import(
        ws.path(),
        &journal_of(vec![e]),
        &["--case", "smoke", "--base", "https://gitea.example.test"],
        Some(TOKEN),
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let s = sample(ws.path(), "get_repos_search/1.json");
    assert_eq!(s["operation"], "get:/repos/search");
    assert_eq!(
        s["request"]["url"],
        "https://gitea.example.test/api/v1/repos/search?q=fixture&limit=5"
    );
}

/// Without --base the base is what render would use: the override variable
/// when set, else template.yaml's test_default.
#[test]
fn base_url_names_the_override_and_the_real_base() {
    let ws = gitea_copy();
    let run = |over: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"));
        cmd.arg("base-url").arg(ws.path());
        match over {
            Some(v) => cmd.env("GITEA_BASE_URL", v),
            None => cmd.env_remove("GITEA_BASE_URL"),
        };
        let out = cmd.output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    };
    assert_eq!(
        run(None),
        (
            Some(0),
            "BASE_URL_VAR='GITEA_BASE_URL'\nREAL_BASE_URL='http://127.0.0.1:3000/api/v1'\n"
                .to_string()
        )
    );
    assert_eq!(
        run(Some("https://gitea.example.test/api/v1")).1,
        "BASE_URL_VAR='GITEA_BASE_URL'\nREAL_BASE_URL='https://gitea.example.test/api/v1'\n"
    );

    let r = import(
        ws.path(),
        &journal_of(vec![entry("/version", 200)]),
        &["--case", "smoke"],
        Some(TOKEN),
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(
        sample(ws.path(), "get_version/1.json")["request"]["url"],
        format!("{}/version", BASE)
    );
}

/// Every `.factory` path goes through the custody module: a symlinked
/// samples directory is refused, and nothing lands where it points.
#[cfg(unix)]
#[test]
fn a_symlinked_samples_directory_is_refused() {
    let ws = gitea_copy();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), ws.path().join(".factory/samples")).unwrap();
    let run = smoke(ws.path(), &journal());
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("symlink"), "{}", run.stderr);
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn input_that_is_not_a_journal_is_an_error() {
    let ws = gitea_copy();
    let run = smoke(ws.path(), &json!({"mappings": []}));
    assert_eq!(run.code, Some(1));
    assert!(run.stderr.contains("no `requests` array"), "{}", run.stderr);
    let run = import(ws.path(), &journal(), &["--base", BASE], Some(TOKEN));
    assert_eq!(run.code, Some(1));
    assert!(
        run.stderr.contains("--case NAME is required"),
        "{}",
        run.stderr
    );
}

#[test]
fn a_journal_that_reports_more_requests_than_it_returns_says_so() {
    let ws = gitea_copy();
    let mut j = journal_of(vec![entry("/version", 200)]);
    j["meta"]["total"] = json!(3);
    let run = smoke(ws.path(), &j);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout
            .contains("the journal reports 3 request(s) and returned 1: 2 not imported"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains(", 2 missing from the journal"),
        "{}",
        run.stdout
    );
}

#[test]
fn status_says_per_operation_whether_its_stub_is_recorded() {
    let ws = gitea_copy();
    assert_eq!(smoke(ws.path(), &journal()).code, Some(0));
    let status = |json: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"));
        cmd.args(["samples", "status"]).arg(ws.path());
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let text = status(false);
    assert!(
        text.contains("samples: 4 of 9 selected operation(s) have a recorded sample; e2e stubs: 0 recorded, 9 spec-derived, 0 none"),
        "{}",
        text
    );
    assert!(
        text.contains("  spec-derived get:/version  1 sample(s), 1 from live  (version.json)"),
        "{}",
        text
    );
    assert!(
        text.contains("next: 4 operation(s) have samples but no recorded stub"),
        "{}",
        text
    );

    // A stub fixtures built from a sample of the operation counts as recorded.
    std::fs::write(
        ws.path().join(".factory/recordings.yaml"),
        "cases:\n  version:\n    sample: get_version/1\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg("fixtures")
        .arg(ws.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_str(&status(true)).unwrap();
    let row = v["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["operation"] == "get:/version")
        .unwrap()
        .clone();
    assert_eq!(
        row,
        json!({"operation": "get:/version", "samples": 1, "live_samples": 1, "stub": "recorded", "stubs": ["version.json"]})
    );
    assert_eq!(v["counts"]["recorded"], 1);
    assert_eq!(v["counts"]["with_samples"], 4);
}

/// The router asks upstreams for br, and a Cloudflare-fronted API answers
/// with it (a real deck-of-cards run: every exchange was br). The body is
/// `{"version":"1.25.0-br"}` compressed by the `brotli` tool, 27 bytes.
#[test]
fn a_brotli_body_is_decoded() {
    let ws = gitea_copy();
    let mut e = entry("/version", 200);
    e["response"]["headers"]["Content-Encoding"] = json!("br");
    e["response"]["headers"]["Content-Length"] = json!("27");
    e["response"]["bodyAsBase64"] = json!("DwuAeyJ2ZXJzaW9uIjoiMS4yNS4wLWJyIn0D");
    e["response"]["body"] = json!("garbage");
    let run = smoke(ws.path(), &journal_of(vec![e]));
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("1 saved"), "{}", run.stdout);
    let v = sample(ws.path(), "get_version/1.json");
    assert_eq!(v["response"]["body"], json!({"version": "1.25.0-br"}));
    assert_eq!(v["response"]["json"], true);
}

/// The same request answered differently is a new sample; answered the same
/// way, a duplicate.
#[test]
fn a_different_response_to_the_same_request_is_a_new_sample() {
    let ws = gitea_copy();
    assert_eq!(
        smoke(ws.path(), &journal_of(vec![entry("/version", 200)])).code,
        Some(0)
    );
    let changed = json_entry("GET", "/version", &json!({"version": "1.26.0"}));
    let run = smoke(ws.path(), &journal_of(vec![changed.clone()]));
    assert!(
        run.stdout.contains("1 saved, 0 duplicate"),
        "{}",
        run.stdout
    );
    assert_eq!(
        sample(ws.path(), "get_version/2.json")["response"]["body"],
        json!({"version": "1.26.0"})
    );
    let run = smoke(ws.path(), &journal_of(vec![changed]));
    assert!(
        run.stdout.contains("0 saved, 1 duplicate"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("same request and response as .factory/samples/get_version/2.json"),
        "{}",
        run.stdout
    );
}

const PLUS_TOKEN: &str = "Ab1+cd2/EF3gh4ij5KL6mn7op8QR9st0uv==";
const PLUS_TOKEN_PCT: &str = "Ab1%2Bcd2%2FEF3gh4ij5KL6mn7op8QR9st0uv%3D%3D";

/// Every spelling of the credential a file or an output line could carry.
fn plus_token_forms() -> [&'static str; 4] {
    [
        PLUS_TOKEN,
        PLUS_TOKEN_PCT,
        "Ab1%2bcd2%2fEF3gh4ij5KL6mn7op8QR9st0uv%3d%3d",
        "Ab1%2Bcd2%2FEF3gh4ij5KL6mn7op8QR9st0uv%3D%3D",
    ]
}

/// A credential sent percent-encoded in the query is recognised after
/// decoding: the sample keeps its variable, no spelling of it is written or
/// printed, and `fixtures` turns the variable into a credential matcher.
#[test]
fn a_percent_encoded_query_credential_becomes_its_variable() {
    let ws = gitea_copy();
    let mut e = entry("/repos/search?q=fixture&limit=5", 200);
    e["request"]["url"] = json!(format!("/repos/search?q=x&token={}", PLUS_TOKEN_PCT));
    // The credential travels in the query only. (A JSON null here was
    // recorded as `"null"`, redacted by name, and fixtures demanded
    // `<redacted:authorization>` of the header: now refused.)
    e["request"]["headers"]
        .as_object_mut()
        .unwrap()
        .remove("Authorization");
    let run = import(
        ws.path(),
        &journal_of(vec![e]),
        &["--case", "smoke", "--base", BASE],
        Some(PLUS_TOKEN),
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let s = sample(ws.path(), "get_repos_search/1.json");
    assert_eq!(
        s["request"]["url"],
        format!("{}/repos/search?q=x&token=%7B%24env.GITEA_TOKEN%7D", BASE)
    );
    assert_eq!(s["scrub"]["replacements"]["credential"], 1);
    for form in plus_token_forms() {
        assert!(!all_text(ws.path()).contains(form), "{}", form);
        assert!(
            !run.stdout.contains(form) && !run.stderr.contains(form),
            "{}: {}",
            form,
            run.stdout
        );
    }
    std::fs::write(
        ws.path().join(".factory/recordings.yaml"),
        "cases:\n  search_repos:\n    sample: get_repos_search/1\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg("fixtures")
        .arg(ws.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let m = read_json(&ws.path().join("tests/fixtures/mappings/search_repos.json"));
    assert_eq!(
        m["request"]["queryParameters"]["token"],
        json!({"matches": ".+"})
    );
    assert_eq!(
        m["request"]["queryParameters"]["q"],
        json!({"equalTo": "x"})
    );
}

/// A query value under a key that names a credential is redacted by name,
/// even when it is not the credential at hand.
#[test]
fn a_sensitive_query_key_is_redacted_by_name() {
    let ws = gitea_copy();
    let mut e = entry("/version", 200);
    e["request"]["url"] = json!("/version?access_token=someone-elses&page=2");
    let run = import(
        ws.path(),
        &journal_of(vec![e]),
        &["--case", "smoke", "--base", BASE],
        None,
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let v = sample(ws.path(), "get_version/1.json");
    assert_eq!(
        v["request"]["url"],
        format!(
            "{}/version?access_token=%3Credacted%3Aaccess_token%3E&page=2",
            BASE
        )
    );
    assert!(!run.stdout.contains("someone-elses"), "{}", run.stdout);
    assert!(!all_text(ws.path()).contains("someone-elses"));
}

/// A form-encoded request body is scrubbed pair by pair, as a query is.
#[test]
fn a_form_body_is_scrubbed_pair_by_pair() {
    let ws = gitea_copy();
    let mut e = entry("/repos/fixture/fixture-repo/issues", 201);
    e["request"]["headers"]["Content-Type"] = json!("application/x-www-form-urlencoded");
    let form = format!("title=Live+smoke&password=hunter2&token={}", PLUS_TOKEN_PCT);
    e["request"]["body"] = json!(form);
    e["request"]["bodyAsBase64"] = Value::Null;
    e["request"]["headers"]["Authorization"] = Value::Null;
    let run = import(
        ws.path(),
        &journal_of(vec![e]),
        &["--case", "smoke", "--base", BASE],
        Some(PLUS_TOKEN),
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let p = sample(ws.path(), "post_repos_owner_repo_issues/1.json");
    assert_eq!(
        p["request"]["body"],
        "title=Live+smoke&password=%3Credacted%3Apassword%3E&token=%7B%24env.GITEA_TOKEN%7D"
    );
    for form in plus_token_forms() {
        assert!(!all_text(ws.path()).contains(form), "{}", form);
    }
    assert!(!all_text(ws.path()).contains("hunter2"));
}

/// The last guard: the credential, in whatever spelling, surviving
/// scrubbing (here as a JSON object key, which the scrubber never rewrites)
/// refuses the case even with --allow-residual, and nothing is written.
#[test]
fn a_credential_that_survives_scrubbing_refuses_the_case() {
    let ws = gitea_copy();
    let lock_before =
        std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap();
    // Raw, and percent-encoded: the check knows every spelling.
    for key in [PLUS_TOKEN, PLUS_TOKEN_PCT] {
        let mut body = serde_json::Map::new();
        body.insert(key.to_string(), json!(1));
        let j = journal_of(vec![
            json_entry("GET", "/user", &Value::Object(body)),
            entry("/version", 200),
        ]);
        for extra in [&[][..], &["--allow-residual"][..]] {
            let mut args = vec!["--case", "smoke", "--base", BASE];
            args.extend_from_slice(extra);
            let run = import(ws.path(), &j, &args, Some(PLUS_TOKEN));
            assert_eq!(
                run.code,
                Some(4),
                "{:?}: {}\n{}",
                extra,
                run.stdout,
                run.stderr
            );
            assert!(
            run.stderr.contains("the value of GITEA_TOKEN survived scrubbing in 1 sample(s); nothing was written"),
            "{}",
            run.stderr
        );
            assert!(!run.stderr.contains(key) && !run.stdout.contains(key));
            assert!(sample_files(ws.path()).is_empty());
            assert_eq!(
                std::fs::read_to_string(ws.path().join(".factory/sources.lock.yaml")).unwrap(),
                lock_before
            );
        }
    }
}

/// WireMock's network-failure text names the upstream URL, query included:
/// the query is never printed.
#[test]
fn a_transport_failure_never_prints_the_upstream_query() {
    let ws = gitea_copy();
    let mut e = entry("/version", 500);
    let text = format!(
        "Network failure trying to make a proxied request from WireMock to http://127.0.0.1:18431/api/v1/version?token={}\r\nConnect failed",
        PLUS_TOKEN_PCT
    );
    e["response"]["body"] = json!(text);
    e["response"]["bodyAsBase64"] = Value::Null;
    let run = import(
        ws.path(),
        &journal_of(vec![e]),
        &["--case", "smoke", "--base", BASE],
        None,
    );
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout
            .contains("to http://127.0.0.1:18431/api/v1/version?<query omitted>"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains(PLUS_TOKEN_PCT), "{}", run.stdout);
}

/// Every refusal is decided before the first write: a lock that cannot be
/// read refuses the case with no sample left behind.
#[test]
fn a_failure_before_writing_leaves_nothing_behind() {
    let ws = gitea_copy();
    std::fs::write(
        ws.path().join(".factory/sources.lock.yaml"),
        "sources: [unclosed\n",
    )
    .unwrap();
    let run = smoke(ws.path(), &journal());
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("sources.lock.yaml"), "{}", run.stderr);
    assert!(
        sample_files(ws.path()).is_empty(),
        "{:?}",
        sample_files(ws.path())
    );
}

/// A base URL with a trailing slash is trimmed once, where both the proxy
/// and the importer read it: WireMock would otherwise send `//version`.
#[test]
fn a_trailing_slash_on_the_base_is_trimmed_for_both_sides() {
    let ws = gitea_copy();
    let out = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg("base-url")
        .arg(ws.path())
        .env("GITEA_BASE_URL", "https://gitea.example.test/api/v1/")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "BASE_URL_VAR='GITEA_BASE_URL'\nREAL_BASE_URL='https://gitea.example.test/api/v1'\n"
    );
}

/// A recorded `Authorization` that holds the credential and another value:
/// stored as the template alone, the other value in no file.
#[test]
fn a_composite_credential_header_is_recorded_as_the_template_alone() {
    let ws = gitea_copy();
    let mut e = entry("/version", 200);
    e["request"]["headers"]["Authorization"] =
        json!(format!("key=OtherAppS3cretQ9 token={}", TOKEN));
    let run = smoke(ws.path(), &journal_of(vec![e]));
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let v = sample(ws.path(), "get_version/1.json");
    assert_eq!(
        v["request"]["headers"]["Authorization"],
        "{$env.GITEA_TOKEN}"
    );
    let text = all_text(ws.path());
    assert!(!text.contains("OtherAppS3cretQ9") && !text.contains(TOKEN));
}
