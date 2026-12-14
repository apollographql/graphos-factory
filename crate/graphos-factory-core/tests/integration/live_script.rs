//! The real `scripts/live.sh`, run against stubs: `rover` prints a schema,
//! the router is a process that sleeps, and `curl` answers the health check
//! and every query with data. What is under test is the script's own case and
//! exclusion loops, not the router or an upstream.
//!
//! `seq` is stubbed with BSD's behaviour — `seq 0 -1` counts down and prints
//! `0` and `-1` — so an index loop built on it fails here on every platform,
//! not only on macOS.

use crate::support::copy_dir;
use std::path::Path;
use std::process::Command;

fn stub(dir: &Path, name: &str, body: &str) {
    let f = dir.join(name);
    std::fs::write(&f, format!("#!/usr/bin/env bash\n{}\n", body)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Run live.sh on a copy of pilots/graphos/gitea whose tests/live.yaml is
/// `live_yaml`, with a stand-in for the credential its AUTH_EXPR names.
/// Returns (exit code, stdout).
fn run_live(live_yaml: &str) -> (Option<i32>, String) {
    let r = run_live_with(live_yaml, &[], None);
    (r.code, r.stdout)
}

/// What one live.sh run left behind, for the `--record` cases.
struct LiveRun {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    ws: tempfile::TempDir,
    /// The stubs' own records: the schema rover was asked to compose, the
    /// stub WireMock was given, and a line per `java` start and per journal
    /// reset.
    scratch: tempfile::TempDir,
}

/// The credential the `--record` cases send through the WireMock stand-in.
const RECORD_TOKEN: &str = "liveRecordToken0123456789abcdefABCDEF";

/// `run_live` with extra arguments and, for `--record`, the journal the
/// stand-in WireMock answers `GET /__admin/requests` with.
fn run_live_with(live_yaml: &str, args: &[&str], journal: Option<&str>) -> LiveRun {
    run_live_with_template(live_yaml, args, journal, |_| {})
}

/// `run_live_with`, after `edit` has changed the workspace copy.
fn run_live_with_template(
    live_yaml: &str,
    args: &[&str],
    journal: Option<&str>,
    edit: impl Fn(&Path),
) -> LiveRun {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let ws = tempfile::tempdir().unwrap();
    copy_dir(&repo.join("pilots/graphos/gitea"), ws.path());
    edit(ws.path());
    std::fs::write(ws.path().join("tests/live.yaml"), live_yaml).unwrap();
    std::fs::write(
        ws.path().join("tests/live/ping.graphql"),
        "query { __typename }\n",
    )
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let journal_file = scratch.path().join("journal.json");
    std::fs::write(
        &journal_file,
        journal.unwrap_or(r#"{"requests":[],"meta":{"total":0}}"#),
    )
    .unwrap();

    let bin = tempfile::tempdir().unwrap();
    // rover keeps a copy of the schema it was asked to compose: the config
    // names it on its `file:` line.
    stub(
        bin.path(),
        "rover",
        r#"f="$(sed -n 's/^ *file: *//p' "$4" | head -1)"; cp "$f" "$SCRATCH/rendered.graphql"
echo 'type Query { ok: Int }'"#,
    );
    // A query arrives on stdin (`jq … | curl … -d @-`): the stub drains it as
    // the real curl does. Exiting without reading would race jq's write, and
    // under live.sh's `pipefail` a broken pipe reads as a curl error.
    // WireMock's admin API answers on 127.0.0.1, once the `java` stand-in
    // has started (as the real one answers only then); every port-busy
    // probe is on localhost and is refused.
    stub(
        bin.path(),
        "curl",
        r#"case "$*" in
  *"/health"*) exit 0 ;;
  *"-X DELETE "*"/__admin/requests"*) echo reset >> "$SCRATCH/calls"; exit 0 ;;
  *"-X POST "*"/__admin/mappings"*) cat > "$SCRATCH/mapping.json"; exit 0 ;;
  *"127.0.0.1:"*"/__admin/requests"*) cat "$SCRATCH/journal.json" ;;
  *"127.0.0.1:"*"/__admin/"*) grep -q '^java' "$SCRATCH/calls" 2>/dev/null ;;
  *"-X POST"*) cat > /dev/null; echo '{"data":{"ok":1}}' ;;
  *) exit 7 ;;
esac"#,
    );
    stub(
        bin.path(),
        "java",
        r#"echo "java $*" >> "$SCRATCH/calls"; exec sleep 30"#,
    );
    stub(
        bin.path(),
        "seq",
        r#"first=$1; last=$2
if [ "$first" -le "$last" ]; then i=$first; while [ "$i" -le "$last" ]; do echo "$i"; i=$((i+1)); done
else i=$first; while [ "$i" -ge "$last" ]; do echo "$i"; i=$((i-1)); done; fi"#,
    );
    let cache = tempfile::tempdir().unwrap();
    stub(cache.path(), "router-2.17.0", "sleep 30");
    std::fs::write(cache.path().join("wiremock-standalone-3.13.2.jar"), "").unwrap();

    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let token = if journal.is_some() {
        RECORD_TOKEN
    } else {
        "stand-in"
    };
    let output = Command::new("bash")
        .arg(Path::new(env!("GRAPHOS_FACTORY_CORE_SCRIPTS_DIR")).join("live.sh"))
        .arg(ws.path())
        .args(args)
        .env("PATH", path)
        .env(
            "GRAPHOS_FACTORY_CORE_BIN",
            env!("CARGO_BIN_EXE_graphos-factory-bare"),
        )
        .env("GRAPHOS_FACTORY_CORE_CACHE", cache.path())
        .env("ROUTER_VERSION", "2.17.0")
        .env("GITEA_TOKEN", token)
        .env("APOLLO_ELV2_LICENSE", "accept")
        .env("SCRATCH", scratch.path())
        .env_remove("GRAPHOS_FACTORY_CORE_LIVE_ENV")
        .env_remove("GITEA_BASE_URL")
        .env_remove("WIREMOCK_PORT")
        .env_remove("WIREMOCK_VERSION")
        .output()
        .unwrap();
    LiveRun {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        ws,
        scratch,
    }
}

/// A suite with no case exercised nothing: `not_run` (exit 3) with a line
/// evidence reads as the reason, never a pass — with or without exclusions.
#[test]
fn no_case_is_not_run_never_a_pass() {
    for yaml in [
        "cases: []\nexclusions: []\n",
        "exclusions:\n  - operation: \"get:/a\"\n    reason: a write\n",
    ] {
        let (code, stdout) = run_live(yaml);
        assert!(
            stdout.contains("live: no case in tests/live.yaml — nothing ran (not_run)\n"),
            "{}",
            stdout
        );
        assert!(!stdout.contains("passed"), "{}", stdout);
        assert_eq!(code, Some(3), "{}", stdout);
    }
}

#[test]
fn cases_and_exclusions_are_each_visited_once() {
    let (code, stdout) = run_live(
        "cases:\n  - name: ping\nexclusions:\n  - operation: \"get:/a\"\n    reason: needs an id\n  - operation: \"get:/b\"\n    reason: a write\n",
    );
    assert!(stdout.contains("PASS: ping (read)"), "{}", stdout);
    assert!(
        stdout.contains("EXCLUDED: get:/a — needs an id"),
        "{}",
        stdout
    );
    assert!(stdout.contains("EXCLUDED: get:/b — a write"), "{}", stdout);
    assert!(
        stdout.contains("live: 1 passed, 0 failed, 2 excluded"),
        "{}",
        stdout
    );
    assert_eq!(code, Some(0), "{}", stdout);
}

/// ADR 0106: a relationship field is excluded by name, on its own prefix,
/// so evidence cannot read it as an operation row.
#[test]
fn a_field_exclusion_is_printed_on_its_own_prefix_and_counted() {
    let (code, stdout) = run_live(
        "cases:\n  - name: ping\nexclusions:\n  - field: \"X_Payment.card\"\n    reason: its only parent is a write\n  - operation: \"get:/a\"\n    reason: needs an id\n",
    );
    assert!(
        stdout.contains("EXCLUDED FIELD: X_Payment.card — its only parent is a write\n"),
        "{}",
        stdout
    );
    assert!(!stdout.contains("EXCLUDED: X_Payment.card"), "{}", stdout);
    assert!(
        stdout.contains("EXCLUDED: get:/a — needs an id"),
        "{}",
        stdout
    );
    assert!(
        stdout.contains("live: 1 passed, 0 failed, 2 excluded"),
        "{}",
        stdout
    );
    assert_eq!(code, Some(0), "{}", stdout);
}

#[test]
fn an_exclusion_naming_both_neither_or_no_reason_fails() {
    for (yaml, line) in [
        (
            "cases:\n  - name: ping\nexclusions:\n  - operation: \"get:/a\"\n    field: \"X_Payment.card\"\n    reason: r\n",
            "FAIL: exclusion 0 names both an operation (get:/a) and a field (X_Payment.card)",
        ),
        (
            "cases:\n  - name: ping\nexclusions:\n  - reason: r\n",
            "FAIL: exclusion 0 names no operation or field",
        ),
        (
            "cases:\n  - name: ping\nexclusions:\n  - field: \"X_Payment.card\"\n",
            "FAIL: exclusion for X_Payment.card gives no reason",
        ),
    ] {
        let (code, stdout) = run_live(yaml);
        assert!(stdout.contains(line), "{}: {}", yaml, stdout);
        assert!(!stdout.contains("EXCLUDED"), "{}: {}", yaml, stdout);
        assert!(
            stdout.contains("live: 1 passed, 1 failed, 0 excluded"),
            "{}: {}",
            yaml,
            stdout
        );
        assert_eq!(code, Some(1), "{}: {}", yaml, stdout);
    }
}

/// One GET /version exchange as WireMock's journal records it, with the
/// credential in its `Authorization` header and `body` in the response.
fn version_journal(body: &str) -> String {
    serde_json::json!({
        "requests": [{
            "request": {
                "url": "/version",
                "method": "GET",
                "headers": {"Host": "127.0.0.1:8080", "Authorization": format!("token {}", RECORD_TOKEN)},
                "body": "",
                "loggedDateString": "2026-11-16T20:07:06.770Z"
            },
            "responseDefinition": {"status": 200, "proxyBaseUrl": "http://127.0.0.1:3000/api/v1"},
            "response": {"status": 200, "headers": {"Content-Type": "application/json"}, "body": body},
            "wasMatched": true
        }],
        "meta": {"total": 1}
    })
    .to_string()
}

fn files_text(dir: &Path) -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        if entry.file_type().unwrap().is_dir() {
            out.push_str(&files_text(&entry.path()));
        } else if let Ok(t) = std::fs::read_to_string(entry.path()) {
            out.push_str(&t);
        }
    }
    out
}

/// `--record`: the schema is rendered against WireMock, WireMock is told to
/// proxy to the real base URL, the journal is reset before the case and
/// imported after it, and the report names the stub's provenance per
/// operation. The credential reaches no file in the workspace and no output.
#[test]
fn record_proxies_through_wiremock_and_imports_each_cases_journal() {
    let r = run_live_with(
        "cases:\n  - name: ping\n",
        &["--record"],
        Some(&version_journal(r#"{"version":"1.25.0"}"#)),
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    let rendered = std::fs::read_to_string(r.scratch.path().join("rendered.graphql")).unwrap();
    assert!(
        rendered.contains(r#"baseURL: "http://127.0.0.1:8080""#),
        "{}",
        rendered
    );
    assert!(
        !rendered.contains(r#"baseURL: "http://127.0.0.1:3000"#),
        "{}",
        rendered
    );
    let mapping: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.scratch.path().join("mapping.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        mapping,
        serde_json::json!({"priority": 10, "request": {"urlPattern": ".*"}, "response": {"proxyBaseUrl": "http://127.0.0.1:3000/api/v1"}})
    );
    let calls = std::fs::read_to_string(r.scratch.path().join("calls")).unwrap();
    assert_eq!(calls.matches("java ").count(), 1, "{}", calls);
    assert!(calls.contains("--disable-request-logging"), "{}", calls);
    // The journal holds the credential in clear: WireMock listens on the
    // loopback interface only.
    assert!(calls.contains("--bind-address 127.0.0.1 "), "{}", calls);
    assert_eq!(calls.matches("reset").count(), 1, "{}", calls);

    assert!(r.stdout.contains("PASS: ping (read)"), "{}", r.stdout);
    assert!(
        r.stdout.contains(
            "live: recording through WireMock 3.13.2, a proxy to http://127.0.0.1:3000/api/v1"
        ),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("samples import: case ping: 1 exchange(s): 1 saved"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("live: recorded 1 case(s) (1 sample(s) saved, 0 duplicate), 0 refused, 0 failed, 0 passing case(s) with nothing recorded"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("  spec-derived get:/version  1 sample(s), 1 from live  (version.json)"),
        "{}",
        r.stdout
    );
    let sample: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.ws.path().join(".factory/samples/get_version/1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(sample["case"], "ping");
    assert_eq!(sample["provenance"], "live");
    assert_eq!(
        sample["request"]["url"],
        "http://127.0.0.1:3000/api/v1/version"
    );
    assert!(!files_text(r.ws.path()).contains(RECORD_TOKEN));
    assert!(!r.stdout.contains(RECORD_TOKEN) && !r.stderr.contains(RECORD_TOKEN));
}

/// Without --record nothing is proxied, started or written.
#[test]
fn without_record_live_renders_the_real_host_and_records_nothing() {
    let r = run_live_with("cases:\n  - name: ping\n", &[], None);
    assert_eq!(r.code, Some(0), "{}", r.stdout);
    let rendered = std::fs::read_to_string(r.scratch.path().join("rendered.graphql")).unwrap();
    assert!(
        rendered.contains(r#"baseURL: "http://127.0.0.1:3000/api/v1""#),
        "{}",
        rendered
    );
    assert!(!r.scratch.path().join("calls").exists());
    assert!(!r.ws.path().join(".factory/samples").exists());
    assert!(!r.stdout.contains("record"), "{}", r.stdout);
    assert_eq!(
        r.stdout,
        "live: Apollo Router 2.17.0 against the real API, 1 case(s)\nPASS: ping (read)\nlive: 1 passed, 0 failed, 0 excluded\n"
    );
}

/// A recording refused for a residual secret does not change the case's
/// verdict, but the run exits 4 so it is not mistaken for a clean recording.
#[test]
fn a_refused_recording_exits_4_after_a_passing_run() {
    let r = run_live_with(
        "cases:\n  - name: ping\n",
        &["--record"],
        Some(&version_journal(
            r#"{"version":"Zq8xLm2pQ7vR4tY9wK3nB6cF1hJ5dS0aE"}"#,
        )),
    );
    assert_eq!(r.code, Some(4), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("PASS: ping (read)"), "{}", r.stdout);
    assert!(
        r.stdout.contains("RECORD REFUSED: ping — a value still looked like a secret after scrubbing; nothing of this case was written"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("live: recorded 0 case(s) (0 sample(s) saved, 0 duplicate), 1 refused, 0 failed, 0 passing case(s) with nothing recorded"),
        "{}",
        r.stdout
    );
    assert!(!r.ws.path().join(".factory/samples/get_version").exists());
}

/// A passing case whose journal is empty never reached WireMock: the proxy
/// was bypassed. Nothing was recorded, and the run says so and exits 4.
#[test]
fn a_passing_case_with_an_empty_journal_exits_4() {
    let r = run_live_with(
        "cases:\n  - name: ping\n",
        &["--record"],
        Some(r#"{"requests":[],"meta":{"total":0}}"#),
    );
    assert_eq!(r.code, Some(4), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("PASS: ping (read)"), "{}", r.stdout);
    assert!(
        r.stdout.contains(
            "RECORD NOTHING: ping — no exchange reached WireMock: the proxy was bypassed"
        ),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout.contains("live: recorded 0 case(s) (0 sample(s) saved, 0 duplicate), 0 refused, 0 failed, 1 passing case(s) with nothing recorded: ping"),
        "{}",
        r.stdout
    );
}

/// A passing case whose every exchange was set aside (here, matching no
/// operation) recorded nothing either.
#[test]
fn a_passing_case_whose_exchanges_were_all_set_aside_exits_4() {
    let journal =
        version_journal(r#"{"version":"1.25.0"}"#).replace("\"/version\"", "\"/no/such/endpoint\"");
    let r = run_live_with("cases:\n  - name: ping\n", &["--record"], Some(&journal));
    assert_eq!(r.code, Some(4), "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stdout
            .contains("RECORD NOTHING: ping — 1 exchange(s), none saved (see the lines above)"),
        "{}",
        r.stdout
    );
}

/// A base URL the binary cannot resolve stops the run before WireMock starts.
#[test]
fn record_without_a_base_url_stops_before_wiremock_starts() {
    let r = run_live_with_template(
        "cases:\n  - name: ping\n",
        &["--record"],
        Some(&version_journal("{}")),
        |ws| {
            let t = ws.join("template.yaml");
            let text = std::fs::read_to_string(&t).unwrap();
            let kept: Vec<&str> = text.lines().collect();
            // Drop the BASE_URL variable (its three lines).
            let at = kept
                .iter()
                .position(|l| l.contains("name: BASE_URL"))
                .unwrap();
            let mut out: Vec<&str> = kept[..at].to_vec();
            out.extend_from_slice(&kept[at + 3..]);
            std::fs::write(&t, out.join("\n")).unwrap();
        },
    );
    assert_eq!(r.code, Some(1), "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stderr.contains("template.yaml declares no BASE_URL"),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr.contains("live: --record needs the real base URL"),
        "{}",
        r.stderr
    );
    let calls = std::fs::read_to_string(r.scratch.path().join("calls")).unwrap_or_default();
    assert!(!calls.contains("java"), "{}", calls);
}
