//! `probe` with a credential, and the stub `fixtures` derives from its sample.
//!
//! probe shells out to curl, so each case runs a one-shot HTTP listener on
//! 127.0.0.1 that records the request it was sent and answers with JSON.
//! A credential header must be recorded as its `{$env.NAME}` template, not
//! as a redaction marker, or `fixtures` writes an `equalTo` on the marker
//! that no request the e2e layer sends can ever match.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;

const TOKEN: &str = "pr0beFixtureToken0123456789abcdefABCDEF";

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

/// A listener that answers one request with `body` and sends back the
/// request's head (request line and headers) as it arrived.
fn serve_once(body: &'static str) -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let length = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|n| n.trim().parse::<usize>().unwrap_or(0))
            })
            .unwrap_or(0);
        let mut rest = vec![0u8; length];
        let _ = reader.read_exact(&mut rest);
        let mut stream = stream;
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.flush();
        let _ = tx.send(head);
    });
    (port, rx)
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn bare(ws: &Path, verb: &str, args: &[&str]) -> Run {
    let out = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg(verb)
        .arg(ws)
        .args(args)
        .env("GITEA_TOKEN", TOKEN)
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .unwrap();
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn probe(ws: &Path, url: &str, extra: &[&str]) -> Run {
    let mut args = vec![
        "--key",
        "get:/version",
        "--url",
        url,
        "--auth-env",
        "GITEA_TOKEN",
    ];
    args.extend_from_slice(extra);
    bare(ws, "probe", &args)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn sample(ws: &Path) -> Value {
    read_json(&ws.join(".factory/samples/get_version/1.json"))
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

/// `fixtures` with one case answered by the probe's sample.
fn fixtures(ws: &Path) -> Run {
    std::fs::write(
        ws.join(".factory/recordings.yaml"),
        "cases:\n  probed_version:\n    sample: get_version/1\n",
    )
    .unwrap();
    bare(ws, "fixtures", &[])
}

fn mapping(ws: &Path) -> Value {
    read_json(&ws.join("tests/fixtures/mappings/probed_version.json"))
}

/// The reported bug: `Authorization: token {value}` was recorded as
/// `<redacted:authorization>`, and fixtures demanded that literal value.
#[test]
fn a_credential_header_keeps_its_template_so_fixtures_matches_any_token() {
    let ws = gitea_copy();
    let (port, sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let run = probe(
        ws.path(),
        &url,
        &["--auth-header", "Authorization: token {value}"],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    // The real request carried the credential.
    let head = sent.recv().unwrap();
    assert!(
        head.contains(&format!("Authorization: token {}", TOKEN)),
        "{}",
        head
    );

    let s = sample(ws.path());
    assert_eq!(
        s["request"]["headers"]["Authorization"], "token {$env.GITEA_TOKEN}",
        "{}",
        s
    );
    assert_eq!(s["scrub"]["credential"], "GITEA_TOKEN");
    assert_eq!(s["response"]["body"], json!({"version": "1.25.0"}));
    assert!(!all_text(ws.path()).contains(TOKEN));
    assert!(!run.stdout.contains(TOKEN) && !run.stderr.contains(TOKEN));

    let run = fixtures(ws.path());
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let m = mapping(ws.path());
    assert_eq!(
        m["request"]["headers"],
        json!({"Authorization": {"matches": ".+"}}),
        "{}",
        m
    );
    assert_eq!(m["request"]["urlPath"], "/version");
}

/// The default `--auth-header` is `Authorization: Bearer {value}`.
#[test]
fn the_default_bearer_header_keeps_its_template() {
    let ws = gitea_copy();
    let (port, sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let run = probe(ws.path(), &url, &[]);
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(sent
        .recv()
        .unwrap()
        .contains(&format!("Authorization: Bearer {}", TOKEN)));
    assert_eq!(
        sample(ws.path())["request"]["headers"]["Authorization"],
        "Bearer {$env.GITEA_TOKEN}"
    );
    assert!(!all_text(ws.path()).contains(TOKEN));
}

/// A sensitive header that does not hold the known credential is still
/// redacted wholesale, and fixtures refuses to demand the redaction marker.
#[test]
fn a_sensitive_header_without_the_credential_stays_redacted_and_fixtures_refuses_it() {
    let ws = gitea_copy();
    let (port, _sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let run = probe(
        ws.path(),
        &url,
        &[
            "--auth-header",
            "Authorization: token {value}",
            "--header",
            "X-Api-Key: another-key-entirely",
        ],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let s = sample(ws.path());
    assert_eq!(s["request"]["headers"]["X-Api-Key"], "<redacted:x-api-key>");
    assert_eq!(
        s["request"]["headers"]["Authorization"],
        "token {$env.GITEA_TOKEN}"
    );
    assert!(!all_text(ws.path()).contains("another-key-entirely"));

    let run = fixtures(ws.path());
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("header X-Api-Key")
            && run.stderr.contains("<redacted:x-api-key>")
            && run.stderr.contains("no request can match"),
        "{}",
        run.stderr
    );
    assert!(!ws
        .path()
        .join("tests/fixtures/mappings/probed_version.json")
        .exists());
}

/// A credential sent in the query is recorded as its variable, as `samples
/// import` records it, and matched on presence. Before, the URL went through
/// the textual scrubber only and the value was written as it was sent.
#[test]
fn a_query_credential_becomes_its_variable() {
    let ws = gitea_copy();
    let (port, sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!(
        "http://127.0.0.1:{}/api/v1/version?access_token={}&limit=5",
        port, TOKEN
    );
    let run = probe(
        ws.path(),
        &url,
        &["--auth-header", "Authorization: token {value}"],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(sent.recv().unwrap().contains(TOKEN));
    let s = sample(ws.path());
    let recorded = s["request"]["url"].as_str().unwrap();
    let pairs: Vec<(String, String)> = url::Url::parse(recorded)
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("access_token".to_string(), "{$env.GITEA_TOKEN}".to_string()),
            ("limit".to_string(), "5".to_string())
        ],
        "{}",
        recorded
    );
    assert!(!all_text(ws.path()).contains(TOKEN));
    assert!(!run.stdout.contains(TOKEN) && !run.stderr.contains(TOKEN));

    let run = fixtures(ws.path());
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert_eq!(
        mapping(ws.path())["request"]["queryParameters"],
        json!({"access_token": {"matches": ".+"}, "limit": {"equalTo": "5"}})
    );
}

/// The credential echoed back in the response body is redacted there too.
#[test]
fn the_credential_echoed_in_the_response_is_never_written() {
    let ws = gitea_copy();
    let body: &'static str = Box::leak(
        format!(r#"{{"note":"your token is {}","version":"1"}}"#, TOKEN).into_boxed_str(),
    );
    let (port, _sent) = serve_once(body);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let run = probe(
        ws.path(),
        &url,
        &["--auth-header", "Authorization: token {value}", "--json"],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let s = sample(ws.path());
    assert_eq!(s["response"]["body"]["note"], "your token is <redacted>");
    assert_eq!(s["scrub"]["replacements"]["credential"], 1);
    assert!(!all_text(ws.path()).contains(TOKEN));
    assert!(!run.stdout.contains(TOKEN) && !run.stderr.contains(TOKEN));
}

/// A sample recorded before probe kept the template: fixtures refuses it
/// rather than write a stub demanding `<redacted:authorization>`.
#[test]
fn fixtures_refuses_a_sample_whose_credential_header_was_redacted() {
    let ws = gitea_copy();
    let dir = ws.path().join(".factory/samples/get_version");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("1.json"),
        serde_json::to_string_pretty(&json!({
            "contract_version": 1,
            "operation": "get:/version",
            "recorded_at": "2026-11-16T00:00:00Z",
            "provenance": "probe",
            "request": {
                "method": "GET",
                "url": "http://127.0.0.1:3000/api/v1/version",
                "headers": {"Authorization": "<redacted:authorization>", "Accept": "application/json"},
                "body": null
            },
            "response": {"status": 200, "content_type": "application/json", "body": {"version": "1"}, "json": true}
        }))
        .unwrap(),
    )
    .unwrap();
    let run = fixtures(ws.path());
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains(".factory/samples/get_version/1.json")
            && run.stderr.contains("header Authorization")
            && run.stderr.contains("<redacted:authorization>"),
        "{}",
        run.stderr
    );
    assert!(!ws
        .path()
        .join("tests/fixtures/mappings/probed_version.json")
        .exists());

    // A redacted query value is refused the same way.
    let mut s = read_json(&dir.join("1.json"));
    s["request"]["headers"] = json!({"Accept": "application/json"});
    s["request"]["url"] =
        json!("http://127.0.0.1:3000/api/v1/version?token=%3Credacted%3Atoken%3E");
    std::fs::write(
        dir.join("1.json"),
        serde_json::to_string_pretty(&s).unwrap(),
    )
    .unwrap();
    let run = fixtures(ws.path());
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("query parameter token") && run.stderr.contains("<redacted:token>"),
        "{}",
        run.stderr
    );
}

// ── a composite header, curl's argument list, hostile values ────────────────

/// `bare` with the credential given, curl replaced by a shim on PATH that
/// records its argument list and then runs the real curl.
fn probe_logged(ws: &Path, token: &str, args: &[&str]) -> (Run, String) {
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("argv.log");
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v curl"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let shim = bin.path().join("curl");
    std::fs::write(
        &shim,
        format!(
            "#!/usr/bin/env bash\nprintf '%s\\0' \"$@\" >> \"{}\"; printf '\\n' >> \"{}\"\nexec {} \"$@\"\n",
            log.display(),
            log.display(),
            real.trim()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg("probe")
        .arg(ws)
        .args(args)
        .env("GITEA_TOKEN", token)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .unwrap();
    (
        Run {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        },
        std::fs::read_to_string(&log).unwrap_or_default(),
    )
}

/// The review's case: a header that carries the credential and something
/// else. Only a bare scheme word is restored; this one is stored as the
/// template alone, and the other value is in no file.
#[test]
fn a_composite_credential_header_is_stored_as_the_template_alone() {
    let ws = gitea_copy();
    let (port, sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let run = probe(
        ws.path(),
        &url,
        &[
            "--auth-header",
            "Authorization: key=OtherAppS3cretQ9 token={value}",
        ],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(sent.recv().unwrap().contains("key=OtherAppS3cretQ9 token="));
    assert_eq!(
        sample(ws.path())["request"]["headers"]["Authorization"],
        "{$env.GITEA_TOKEN}"
    );
    let text = all_text(ws.path());
    assert!(!text.contains("OtherAppS3cretQ9") && !text.contains(TOKEN));
    let run = fixtures(ws.path());
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert_eq!(
        mapping(ws.path())["request"]["headers"],
        json!({"Authorization": {"matches": ".+"}})
    );
}

#[test]
fn the_credential_never_reaches_curl_s_argument_list() {
    for token in [
        TOKEN,
        r#"a"b\c$(id)'d-hostile"#,
        "@/etc/passwd-not-a-file",
        "-K-looks-like-a-flag",
    ] {
        // In a header.
        let ws = gitea_copy();
        let (port, sent) = serve_once(r#"{"version":"1.25.0"}"#);
        let url = format!("http://127.0.0.1:{}/api/v1/version", port);
        let (run, argv) = probe_logged(
            ws.path(),
            token,
            &[
                "--key",
                "get:/version",
                "--url",
                &url,
                "--auth-env",
                "GITEA_TOKEN",
            ],
        );
        assert_eq!(
            run.code,
            Some(0),
            "{}: {}\n{}",
            token,
            run.stdout,
            run.stderr
        );
        assert!(
            sent.recv()
                .unwrap()
                .contains(&format!("Authorization: Bearer {}\r\n", token)),
            "{}: the API did not get the value as given",
            token
        );
        assert!(argv.starts_with("-q\0-K\0-\0"), "{:?}", argv);
        assert!(
            !argv.contains(token),
            "{}: on curl's argv: {:?}",
            token,
            argv
        );
        assert!(!all_text(ws.path()).contains(token));
    }
    // In the URL.
    let ws = gitea_copy();
    let (port, _sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version?token={}", port, TOKEN);
    let (run, argv) = probe_logged(
        ws.path(),
        TOKEN,
        &[
            "--key",
            "get:/version",
            "--url",
            &url,
            "--auth-env",
            "GITEA_TOKEN",
            "--auth-header",
            "X-Unused: {value}",
        ],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(!argv.contains(TOKEN), "{:?}", argv);
}

#[test]
fn a_header_starting_with_at_or_holding_a_line_break_is_refused() {
    let ws = gitea_copy();
    for header in ["@/etc/passwd", "X-A: b\rX-Evil: 1"] {
        let (run, argv) = probe_logged(
            ws.path(),
            TOKEN,
            &[
                "--key",
                "get:/version",
                "--url",
                "http://127.0.0.1:9/api/v1/version",
                "--header",
                header,
            ],
        );
        assert_eq!(
            run.code,
            Some(1),
            "{}: {}\n{}",
            header,
            run.stdout,
            run.stderr
        );
        assert!(
            run.stderr
                .contains("probe: the request cannot be written: "),
            "{}",
            run.stderr
        );
        assert!(argv.is_empty(), "curl ran: {:?}", argv);
    }
}

/// A credential shorter than the scrubber's pattern length is matched only
/// where it is sent whole; anywhere else in a header it refuses the sample.
#[test]
fn a_short_credential_is_templated_only_where_it_is_whole() {
    let ws = gitea_copy();
    let (port, _sent) = serve_once(r#"{"version":"1.25.0","note":"abc12"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let (run, _) = probe_logged(
        ws.path(),
        "abc12",
        &[
            "--key",
            "get:/version",
            "--url",
            &url,
            "--auth-env",
            "GITEA_TOKEN",
        ],
    );
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let s = sample(ws.path());
    assert_eq!(
        s["request"]["headers"]["Authorization"],
        "Bearer {$env.GITEA_TOKEN}"
    );
    // Not a pattern: the body's "abc12" is left alone.
    assert_eq!(s["response"]["body"]["note"], "abc12");

    let ws = gitea_copy();
    let (port, _sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let (run, _) = probe_logged(
        ws.path(),
        "abc12",
        &[
            "--key",
            "get:/version",
            "--url",
            &url,
            "--auth-env",
            "GITEA_TOKEN",
            "--auth-header",
            "X-Custom: v=abc12;x",
        ],
    );
    assert_eq!(run.code, Some(4), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr
            .contains("a credential shorter than 8 characters"),
        "{}",
        run.stderr
    );
    assert!(!ws
        .path()
        .join(".factory/samples/get_version/1.json")
        .exists());
}

#[test]
fn fixtures_refuses_a_redaction_in_the_path() {
    let ws = gitea_copy();
    let (port, _sent) = serve_once(r#"{"version":"1.25.0"}"#);
    let url = format!("http://127.0.0.1:{}/api/v1/version", port);
    let run = probe(ws.path(), &url, &[]);
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let f = ws.path().join(".factory/samples/get_version/1.json");
    let mut s = read_json(&f);
    s["request"]["url"] = json!(format!(
        "http://127.0.0.1:{}/api/v1/version/<redacted>/x",
        port
    ));
    std::fs::write(&f, serde_json::to_string_pretty(&s).unwrap()).unwrap();
    let run = fixtures(ws.path());
    assert_ne!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr
            .contains("the recorded path is /api/v1/version/<redacted>/x, a redaction"),
        "{}",
        run.stderr
    );
}
