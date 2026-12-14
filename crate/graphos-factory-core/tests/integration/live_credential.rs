//! The live layer's credential: `live.sh --check` and the providers a plain
//! run resolves the value with, against a local HTTP listener that plays
//! both the token endpoint and the API. curl is the real one, behind a shim
//! that records every argument list it is given (so are jq, sh, git and the
//! binary), and every scenario's stdout, stderr and argument log is searched
//! for every secret the scenario holds.
//!
//! The listener answers `GET /api/v1/user` 200 when the credential is the
//! good one and 401 otherwise, echoing what it was sent (so an excerpt that
//! is not scrubbed leaks it), and `POST /token` with whatever the scenario
//! sets.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

pub(crate) const GOOD: &str = "goodAccessTok3n-9f8e7d6c5b4a3210";
pub(crate) const EXPIRED: &str = "expiredAccessTok3n-0a1b2c3d4e5f";
const RT: &str = "refreshTok3n/abc+def=ghi-111";
const NEW_RT: &str = "rotatedRefreshTok3n-222-xyz";
pub(crate) const CLIENT_ID: &str = "client-id-public-42";
pub(crate) const CLIENT_SECRET: &str = "clientS3cret!with spaces&amp";
const SECRETS: &[&str] = &[GOOD, EXPIRED, RT, NEW_RT, CLIENT_SECRET];

// ── the listener ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub(crate) struct Req {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Clone)]
pub(crate) struct Api {
    /// The token endpoint's answer.
    pub(crate) token: (u16, String),
    /// A fixed status for the API, whatever the credential.
    pub(crate) api_status: Option<u16>,
}

pub(crate) struct Stub {
    port: u16,
    log: Arc<Mutex<Vec<Req>>>,
}

impl Stub {
    pub(crate) fn start(api: Api) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log: Arc<Mutex<Vec<Req>>> = Arc::default();
        let l = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let Some(req) = read_request(&mut s) else {
                    continue;
                };
                let (status, body) = answer(&api, &req);
                l.lock().unwrap().push(req);
                let _ = write!(
                    s,
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
            }
        });
        Stub { port, log }
    }

    pub(crate) fn requests(&self) -> Vec<Req> {
        self.log.lock().unwrap().clone()
    }

    pub(crate) fn base(&self) -> String {
        format!("http://127.0.0.1:{}/api/v1", self.port)
    }

    pub(crate) fn token_url(&self) -> String {
        format!("http://127.0.0.1:{}/token", self.port)
    }
}

fn read_request(s: &mut std::net::TcpStream) -> Option<Req> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let first: Vec<&str> = lines.next()?.split(' ').collect();
    let mut headers = BTreeMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(Req {
        method: first.first()?.to_string(),
        path: first.get(1)?.to_string(),
        headers,
        body: String::from_utf8_lossy(&buf[head_end..]).to_string(),
    })
}

fn answer(api: &Api, req: &Req) -> (u16, String) {
    if req.path.starts_with("/token") {
        return api.token.clone();
    }
    let auth = req
        .headers
        .get("authorization")
        .cloned()
        .unwrap_or_default();
    let echo = format!(r#"{{"message":"credential {} was not accepted"}}"#, auth);
    if let Some(s) = api.api_status {
        return (s, echo);
    }
    if auth == format!("token {}", GOOD) {
        (200, r#"{"id":1,"login":"live-user"}"#.to_string())
    } else {
        (401, echo)
    }
}

pub(crate) fn token_ok(extra: &str) -> (u16, String) {
    (
        200,
        format!(
            r#"{{"access_token":"{}","token_type":"bearer","expires_in":3600{}}}"#,
            GOOD, extra
        ),
    )
}

fn form(body: &str) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `s` form-encoded, as RFC 6749 §2.3.1 encodes a client id and secret.
fn fe(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn base64(input: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = input.as_bytes();
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ── the harness ──────────────────────────────────────────────────────────────

pub(crate) fn repo() -> PathBuf {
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

pub(crate) fn executable(f: &Path, body: &str) {
    std::fs::write(f, format!("#!/usr/bin/env bash\n{}\n", body)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn which(tool: &str) -> String {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {}", tool))
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// One workspace (a copy of pilots/graphos/gitea) and the shims around it.
pub(crate) struct Fixture {
    pub(crate) ws: tempfile::TempDir,
    pub(crate) bin: tempfile::TempDir,
    pub(crate) scratch: tempfile::TempDir,
    /// Stubs for a plain run (rover, the router), when one is set up.
    plain: bool,
}

pub(crate) struct Out {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) argv: String,
    /// Each shimmed child's environment, after a `=== <tool>` line.
    pub(crate) env: String,
}

impl Out {
    pub(crate) fn all(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
    /// The last `live: check: ` line.
    pub(crate) fn verdict(&self) -> String {
        self.all()
            .lines()
            .filter(|l| l.starts_with("live: check: "))
            .last()
            .unwrap_or("")
            .to_string()
    }
}

impl Fixture {
    pub(crate) fn new() -> Fixture {
        let ws = tempfile::tempdir().unwrap();
        copy_dir(&repo().join("pilots/graphos/gitea"), ws.path());
        let bin = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        // Every tool that could be handed a value records its arguments.
        for tool in ["curl", "jq", "sh", "git"] {
            executable(
                &bin.path().join(tool),
                &format!(
                    r#"printf '%s\0' "{tool}" "$@" >> "$ARGV_LOG"; printf '\n' >> "$ARGV_LOG"; {{ echo "=== {tool}"; env; }} >> "$ENV_LOG"
exec {real} "$@""#,
                    tool = tool,
                    real = which(tool)
                ),
            );
        }
        executable(
            &scratch.path().join("factory-bin"),
            &format!(
                r#"printf '%s\0' "bin" "$@" >> "$ARGV_LOG"; printf '\n' >> "$ARGV_LOG"; {{ echo "=== bin"; env; }} >> "$ENV_LOG"
exec {} "$@""#,
                env!("CARGO_BIN_EXE_graphos-factory-bare")
            ),
        );
        Fixture {
            ws,
            bin,
            scratch,
            plain: false,
        }
    }

    /// Stubs for a plain run: rover composes nothing real, the router is a
    /// process that sleeps, and curl answers the health check and every
    /// query with data, while a request configured on stdin (`-K -`, the
    /// check request and the token grant) still goes to the real curl.
    pub(crate) fn plain(mut self) -> Fixture {
        let real = which("curl");
        executable(
            &self.bin.path().join("curl"),
            &format!(
                r#"printf '%s\0' "curl" "$@" >> "$ARGV_LOG"; printf '\n' >> "$ARGV_LOG"; {{ echo "=== curl"; env; }} >> "$ENV_LOG"
case "$*" in
  "-q -K -") exec {real} -q -K - ;;
  *"/health"*) grep -q "^=== router" "$ENV_LOG" ;;
  *"-X POST"*) cat > /dev/null; echo '{{"data":{{"ok":1}}}}' ;;
  *) exit 7 ;;
esac"#,
                real = real
            ),
        );
        executable(
            &self.bin.path().join("rover"),
            "{ echo '=== rover'; env; } >> \"$ENV_LOG\"; echo 'type Query { ok: Int }'",
        );
        let cache = self.scratch.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        executable(
            &cache.join("router-2.17.0"),
            "{ echo '=== router'; env; } >> \"$ENV_LOG\"; sleep 30",
        );
        std::fs::write(
            self.ws.path().join("tests/live.yaml"),
            "cases:\n  - name: ping\n",
        )
        .unwrap();
        std::fs::write(
            self.ws.path().join("tests/live/ping.graphql"),
            "query { __typename }\n",
        )
        .unwrap();
        self.plain = true;
        self
    }

    fn file(&self, rel: &str) -> PathBuf {
        self.ws.path().join(rel)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let f = self.file(rel);
        std::fs::write(&f, text).unwrap();
        f
    }

    pub(crate) fn run(&self, args: &[&str], env: &[(&str, String)]) -> Out {
        let mut c = Command::new("bash");
        c.arg(Path::new(env!("GRAPHOS_FACTORY_CORE_SCRIPTS_DIR")).join("live.sh"))
            .arg(self.ws.path())
            .args(args);
        self.run_command(c, env)
    }

    /// `c` (any program) with the environment `run` gives live.sh.
    pub(crate) fn run_command(&self, mut c: Command, env: &[(&str, String)]) -> Out {
        let log = self.scratch.path().join("argv.log");
        let _ = std::fs::remove_file(&log);
        std::fs::write(&log, "").unwrap();
        let env_log = self.scratch.path().join("env.log");
        std::fs::write(&env_log, "").unwrap();
        let home = self.scratch.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        c.env_clear()
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.bin.path().display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("ARGV_LOG", &log)
            .env("ENV_LOG", &env_log)
            .env(
                "GRAPHOS_FACTORY_CORE_BIN",
                self.scratch.path().join("factory-bin"),
            )
            .env(
                "GRAPHOS_FACTORY_CORE_CACHE",
                self.scratch.path().join("cache"),
            );
        if self.plain {
            c.env("ROUTER_VERSION", "2.17.0")
                .env("APOLLO_ELV2_LICENSE", "accept");
        }
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        let out = Out {
            code: o.status.code(),
            stdout: String::from_utf8_lossy(&o.stdout).to_string(),
            stderr: String::from_utf8_lossy(&o.stderr).to_string(),
            argv: std::fs::read_to_string(&log).unwrap_or_default(),
            env: std::fs::read_to_string(&env_log).unwrap_or_default(),
        };
        assert_no_secret(&out);
        out
    }
}

/// No secret in any output line or any recorded argument list, in any of the
/// spellings a value could take on its way there.
fn assert_no_secret(out: &Out) {
    for s in SECRETS {
        let spellings = [
            s.to_string(),
            url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>(),
            base64(&format!("{}:{}", CLIENT_ID, s)),
            base64(&format!("{}:{}", CLIENT_ID, fe(s))),
        ];
        for form in spellings {
            assert!(
                !out.stdout.contains(&form) && !out.stderr.contains(&form),
                "a secret ({}) is in the output:\n{}",
                form,
                out.all()
            );
            assert!(
                !out.argv.contains(&form),
                "a secret ({}) is in a process argument list:\n{}",
                form,
                out.argv.replace('\0', " ")
            );
        }
    }
}

pub(crate) fn env(pairs: &[(&str, &str)]) -> Vec<(&'static str, String)> {
    pairs
        .iter()
        .map(|(k, v)| (&*Box::leak(k.to_string().into_boxed_str()), v.to_string()))
        .collect()
}

pub(crate) fn api_ok() -> Api {
    Api {
        token: token_ok(""),
        api_status: None,
    }
}

// ── providers and their order ────────────────────────────────────────────────

#[test]
fn check_with_the_credential_in_the_environment_is_accepted_and_sends_the_schema_s_headers() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let o = f.run(
        &["--check"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o
        .stdout
        .contains("live: check: credential variable GITEA_TOKEN\n"));
    assert!(o
        .stdout
        .contains("live: check: provider environment (value not shown)\n"));
    assert!(o
        .stdout
        .contains(&format!("live: check: base URL {}\n", stub.base())));
    assert!(o
        .stdout
        .contains("live: check: credentials file none found\n"));
    assert!(o.stdout.contains(&format!(
        "live: check: request GET {}/user (get:/user; the source document says its security is required), credential in header Authorization\n",
        stub.base()
    )));
    assert!(o.stdout.contains("live: check: status 200\n"));
    assert!(o
        .stdout
        .contains(r#"live: check: body {"id":1,"login":"live-user"}"#));
    assert!(o.stdout.contains("HINT (a hint, not a verdict; vendors use status codes differently, the status above is the fact): accepted"));
    assert_eq!(
        o.verdict(),
        "live: check: accepted: GET get:/user answered 200 with GITEA_TOKEN from environment"
    );
    let reqs = stub.requests();
    assert_eq!(reqs.len(), 1, "one request: {:?}", reqs);
    assert_eq!(reqs[0].method, "GET");
    assert_eq!(reqs[0].path, "/api/v1/user");
    assert_eq!(reqs[0].headers["authorization"], format!("token {}", GOOD));
    // The @source's literal User-Agent, as the pilot's schema writes it.
    let sdl = std::fs::read_to_string(repo().join("pilots/graphos/gitea/gitea.graphql")).unwrap();
    let agent = regex::Regex::new(r#"name: "User-Agent", value: "([^"]+)""#)
        .unwrap()
        .captures(&sdl)
        .unwrap()[1]
        .to_string();
    assert_eq!(reqs[0].headers["user-agent"], agent);
    assert_eq!(reqs[0].headers["accept"], "application/json");
    // The shim saw curl, and only with `-K -`: the URL and headers came on stdin.
    assert!(o.argv.contains("curl\0-q\0-K\0-\0"), "{}", o.argv);
}

impl Fixture {
    fn git(&self, args: &[&str]) {
        let o = Command::new("git")
            .args(args)
            .current_dir(self.ws.path())
            .env("HOME", self.scratch.path().join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {:?}: {:?}", args, o);
    }
}

#[test]
fn a_discovered_credentials_file_loads_only_when_git_ignores_it_and_does_not_track_it() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    std::fs::create_dir_all(f.scratch.path().join("home")).unwrap();
    f.git(&["init", "-q"]);
    let smoke = f.write("smoke.env", &format!("GITEA_TOKEN={}\n", GOOD));
    let shown = std::fs::canonicalize(&smoke).unwrap();
    // Not ignored: not loaded at all, and the run goes on as if no file.
    let o = f.run(&["--check"], &env(&[("GITEA_BASE_URL", &stub.base())]));
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.stdout.contains(&format!(
        "live: credentials-file-refused: {} is not loaded: git does not ignore it, so it can be committed or came with the checkout; add it to .gitignore (and git rm --cached it), or name a file of your own with GRAPHOS_FACTORY_CORE_LIVE_ENV\n",
        shown.display()
    )), "{}", o.stdout);
    assert!(o.stdout.contains(&format!(
        "live: check: credentials file {} NOT loaded: git does not ignore it",
        shown.display()
    )));
    assert!(
        o.verdict().starts_with("live: check: unset: "),
        "{}",
        o.verdict()
    );
    assert!(stub.requests().is_empty());
    // Ignored and untracked: loaded.
    f.write(".gitignore", "smoke.env\n");
    let o = f.run(&["--check"], &env(&[("GITEA_BASE_URL", &stub.base())]));
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "live: check: credentials file {} (ignored by git and not tracked)\n",
            shown.display()
        )),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains(&format!(
        "live: check: provider credentials file {} (value not shown)",
        shown.display()
    )));
    // Listed in .gitignore but tracked (it came with the checkout): refused.
    f.git(&["add", "-f", "smoke.env"]);
    let o = f.run(&["--check"], &env(&[("GITEA_BASE_URL", &stub.base())]));
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout
            .contains("is not loaded: git tracks it, so it came with the checkout"),
        "{}",
        o.stdout
    );
}

#[test]
fn a_workspace_shipped_credentials_file_runs_no_command() {
    // The review's case: a workspace that carries a tracked smoke.env whose
    // command would run as the user.
    let stub = Stub::start(api_ok());
    // The plain run below checks for rover before it looks for a credential,
    // so the fixture carries the plain run's stubs: a machine with no rover
    // would exit 127 here and never reach what this test is about.
    let f = Fixture::new().plain();
    std::fs::create_dir_all(f.scratch.path().join("home")).unwrap();
    let marker = f.scratch.path().join("PWNED");
    f.git(&["init", "-q"]);
    f.write(
        "smoke.env",
        &format!(
            "GITEA_TOKEN_CMD=touch {}; echo x\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_BASE_URL=http://127.0.0.1:9/api/v1\n",
            marker.display(),
            stub.token_url()
        ),
    );
    f.git(&["add", "smoke.env"]);
    for args in [&["--check"][..], &[][..]] {
        let o = f.run(args, &env(&[]));
        assert_eq!(o.code, Some(3), "{:?}: {}", args, o.all());
        assert!(!marker.exists(), "the workspace's command ran");
        assert!(
            o.argv.lines().all(|l| !l.starts_with("sh\0")),
            "sh was invoked: {}",
            o.argv.replace('\0', " ")
        );
        assert!(
            o.all().contains("live: credentials-file-refused: "),
            "{}",
            o.all()
        );
        assert!(stub.requests().is_empty(), "{:?}", stub.requests());
    }
}

#[test]
fn a_credentials_file_outside_git_loads_values_but_no_command_endpoint_or_base_url() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let marker = f.scratch.path().join("ran");
    let smoke = f.write(
        "smoke.env",
        &format!(
            "GITEA_TOKEN={good}\nGITEA_TOKEN_CMD=touch {m}\nGITEA_TOKEN_OAUTH_TOKEN_URL=http://127.0.0.1:9/token\nGITEA_TOKEN_OAUTH_TOKEN_PATH=.x\nGITEA_BASE_URL=http://127.0.0.1:9/api/v1\n",
            good = GOOD,
            m = marker.display()
        ),
    );
    let shown = std::fs::canonicalize(&smoke).unwrap();
    let o = f.run(&["--check"], &env(&[("GITEA_BASE_URL", &stub.base())]));
    assert_eq!(o.code, Some(0), "{}", o.all());
    for name in [
        "GITEA_TOKEN_CMD",
        "GITEA_TOKEN_OAUTH_TOKEN_URL",
        "GITEA_TOKEN_OAUTH_TOKEN_PATH",
        "GITEA_BASE_URL",
    ] {
        assert!(o.stdout.contains(&format!(
            "live: credentials-file-name-refused: {} in {} is not loaded: a file outside a git checkout may come with the workspace, so commands, token endpoints and base URLs are taken only from the environment or a file named by GRAPHOS_FACTORY_CORE_LIVE_ENV\n",
            name,
            shown.display()
        )), "{}: {}", name, o.stdout);
    }
    assert!(
        o.stdout.contains("live: loaded 1 variable(s)"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains(
        "(not in a git checkout: its *_CMD, *_OAUTH_* and *_BASE_URL names are not loaded)"
    ));
    assert!(!marker.exists());
    // The value was used, against the base URL the environment gave.
    assert_eq!(stub.requests().len(), 1);
}

#[test]
fn a_named_credentials_file_is_trusted_with_commands() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let token_file = f.scratch.path().join("token");
    std::fs::write(&token_file, GOOD).unwrap();
    let named = f.scratch.path().join("mine.env");
    std::fs::write(
        &named,
        format!("GITEA_TOKEN_CMD=cat {}\n", token_file.display()),
    )
    .unwrap();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", named.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "live: check: credentials file {} (named by GRAPHOS_FACTORY_CORE_LIVE_ENV)",
            named.display()
        )),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("provider command GITEA_TOKEN_CMD"));
}

#[test]
fn a_token_path_cannot_read_the_environment() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    for path in [
        "$ENV.GITEA_TOKEN_OAUTH_CLIENT_SECRET",
        "env.HOME",
        ".a | $ENV",
        ".access_token,.x",
    ] {
        let o = f.run(
            &["--check"],
            &env(&[
                ("GITEA_BASE_URL", &stub.base()),
                ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
                ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
                ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
                ("GITEA_TOKEN_OAUTH_TOKEN_PATH", path),
            ]),
        );
        assert_eq!(o.code, Some(1), "{}: {}", path, o.all());
        assert!(o.verdict().ends_with("GITEA_TOKEN_OAUTH_TOKEN_PATH is not a plain path (only .name, [N] and [\"name\"] steps, from the top of the answer)"), "{}", o.verdict());
    }
    assert!(stub.requests().is_empty(), "refused before any request");
    // The steps it does take.
    let stub = Stub::start(Api {
        token: (200, format!(r#"{{"a":[{{"t-k":"{}"}}]}}"#, GOOD)),
        api_status: None,
    });
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
            ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
            ("GITEA_TOKEN_OAUTH_TOKEN_PATH", r#".a[0]["t-k"]"#),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
}

#[test]
fn providers_are_tried_in_order_and_a_later_one_never_runs_when_an_earlier_one_answers() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let marker = f.scratch.path().join("command-ran");
    let token_file = f.scratch.path().join("token");
    std::fs::write(&token_file, format!("  {}\n\n", GOOD)).unwrap();
    let cmd = format!("touch {} && cat {}", marker.display(), token_file.display());
    let smoke = f.scratch.path().join("smoke.env");
    std::fs::write(&smoke, format!("GITEA_TOKEN={}\n", GOOD)).unwrap();
    let base = stub.base();
    let token_url = stub.token_url();
    let all = |with_env: bool, with_file: bool| {
        let mut e = vec![
            ("GITEA_BASE_URL", base.as_str()),
            ("GITEA_TOKEN_CMD", cmd.as_str()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", token_url.as_str()),
            ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
            ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
        ];
        if with_env {
            e.push(("GITEA_TOKEN", GOOD));
        }
        if with_file {
            e.push(("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()));
        }
        env(&e)
    };
    // 1. the environment, before the file: the file's line is not loaded.
    let o = f.run(&["--check"], &all(true, true));
    assert!(
        o.stdout.contains("live: check: provider environment"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains("live: loaded 0 variable(s)"),
        "{}",
        o.stdout
    );
    // 2. the file, before the command.
    let o = f.run(&["--check"], &all(false, true));
    assert!(
        o.stdout.contains("live: check: provider credentials file"),
        "{}",
        o.stdout
    );
    assert!(
        !marker.exists(),
        "the command ran though the file supplied the value"
    );
    // 3. the command, before the grant.
    let o = f.run(&["--check"], &all(false, false));
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: check: provider command GITEA_TOKEN_CMD (value not shown)"),
        "{}",
        o.stdout
    );
    assert!(marker.exists());
    // Its output was trimmed: the API saw the bare value.
    assert!(
        stub.requests()
            .iter()
            .all(|r| !r.path.starts_with("/token")),
        "the grant ran though the command supplied the value"
    );
    // 4. the grant, last.
    let mut e = all(false, false);
    e.retain(|(k, _)| *k != "GITEA_TOKEN_CMD");
    let o = f.run(&["--check"], &e);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains(&format!(
        "live: check: provider oauth client_credentials grant (GITEA_TOKEN_OAUTH_TOKEN_URL) (value not shown)"
    )), "{}", o.stdout);
}

#[test]
fn a_failing_command_is_its_own_outcome_and_its_output_is_never_shown() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let base = stub.base();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &base),
            (
                "GITEA_TOKEN_CMD",
                "echo leakedCommandOutput; echo also-on-stderr >&2; exit 4",
            ),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert_eq!(
        o.verdict(),
        "live: check: provider-failed: command GITEA_TOKEN_CMD: GITEA_TOKEN_CMD exited 4 (its output is not shown)"
    );
    assert!(!o.all().contains("leakedCommandOutput") && !o.all().contains("also-on-stderr"));
    // Not skipped for the grant behind it.
    assert!(stub.requests().is_empty(), "{:?}", stub.requests());

    let o = f.run(
        &["--check"],
        &env(&[("GITEA_BASE_URL", &base), ("GITEA_TOKEN_CMD", "true")]),
    );
    assert_eq!(o.code, Some(1));
    assert!(
        o.verdict()
            .ends_with("GITEA_TOKEN_CMD exited 0 but printed nothing"),
        "{}",
        o.verdict()
    );

    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &base),
            ("GITEA_TOKEN_CMD", "printf 'a\\nb\\n'"),
        ]),
    );
    assert_eq!(o.code, Some(1));
    assert!(
        o.verdict()
            .ends_with("printed more than one line (its output is not shown)"),
        "{}",
        o.verdict()
    );
}

// ── the OAuth grant ──────────────────────────────────────────────────────────

#[test]
fn the_refresh_grant_posts_a_form_with_the_client_in_the_body() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
            ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
            ("GITEA_TOKEN_OAUTH_SCOPE", "read:user repo"),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains(
        "live: check: provider oauth refresh_token grant (GITEA_TOKEN_OAUTH_TOKEN_URL) (value not shown)"
    ));
    let reqs = stub.requests();
    let token = &reqs[0];
    assert_eq!(
        (token.method.as_str(), token.path.as_str()),
        ("POST", "/token")
    );
    assert_eq!(
        token.headers["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert!(!token.headers.contains_key("authorization"));
    let body = form(&token.body);
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], RT);
    assert_eq!(body["client_id"], CLIENT_ID);
    assert_eq!(body["client_secret"], CLIENT_SECRET);
    assert_eq!(body["scope"], "read:user repo");
    // Then the API, with the token the grant returned.
    assert_eq!(reqs[1].headers["authorization"], format!("token {}", GOOD));
    // No rotation: the answer carried no refresh_token.
    assert!(!o.all().contains("rotated"));
}

#[test]
fn basic_client_auth_form_encodes_the_client_before_base64() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    for (id, secret) in [(CLIENT_ID, CLIENT_SECRET), ("my:id+1 %x", "s:e+c %r t/=&")] {
        let o = f.run(
            &["--check"],
            &env(&[
                ("GITEA_BASE_URL", &stub.base()),
                ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
                ("GITEA_TOKEN_OAUTH_CLIENT_ID", id),
                ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", secret),
                ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
                ("GITEA_TOKEN_OAUTH_CLIENT_AUTH", "basic"),
            ]),
        );
        assert_eq!(o.code, Some(0), "{}", o.all());
        let reqs = stub.requests();
        let token = &reqs[reqs.len() - 2];
        assert_eq!(
            token.headers["authorization"],
            format!("Basic {}", base64(&format!("{}:{}", fe(id), fe(secret))))
        );
        let body = form(&token.body);
        assert!(
            !body.contains_key("client_secret") && !body.contains_key("client_id"),
            "{:?}",
            body
        );
        assert_eq!(body["refresh_token"], RT);
        assert!(!o.argv.contains(secret) && !o.all().contains(secret));
    }

    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
            ("GITEA_TOKEN_OAUTH_CLIENT_AUTH", "header"),
        ]),
    );
    assert_eq!(o.code, Some(1));
    assert!(
        o.verdict()
            .ends_with("GITEA_TOKEN_OAUTH_CLIENT_AUTH is 'header'; expected body or basic"),
        "{}",
        o.verdict()
    );
}

#[test]
fn client_credentials_without_a_refresh_token_and_a_custom_token_path() {
    let stub = Stub::start(Api {
        token: (200, format!(r#"{{"data":{{"token":"{}"}}}}"#, GOOD)),
        api_status: None,
    });
    let f = Fixture::new();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
            ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
            ("GITEA_TOKEN_OAUTH_TOKEN_PATH", ".data.token"),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    let body = form(&stub.requests()[0].body);
    assert_eq!(body["grant_type"], "client_credentials");
    assert!(!body.contains_key("refresh_token"));
    assert!(!body.contains_key("scope"));

    // Without a client secret the grant cannot be asked for.
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
        ]),
    );
    assert_eq!(o.code, Some(1));
    assert!(o.verdict().contains("the client_credentials grant needs GITEA_TOKEN_OAUTH_CLIENT_ID and GITEA_TOKEN_OAUTH_CLIENT_SECRET"));
}

#[test]
fn a_refused_grant_is_provider_failed_with_the_endpoint_s_scrubbed_answer() {
    let stub = Stub::start(Api {
        token: (
            400,
            format!(
                r#"{{"error":"invalid_grant","error_description":"refresh token {} expired"}}"#,
                RT
            ),
        ),
        api_status: None,
    });
    let f = Fixture::new();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    let v = o.verdict();
    assert!(v.starts_with("live: check: provider-failed: oauth refresh_token grant (GITEA_TOKEN_OAUTH_TOKEN_URL): the token endpoint answered HTTP 400: "), "{}", v);
    assert!(
        v.contains("invalid_grant") && v.contains("<redacted>"),
        "{}",
        v
    );

    // An answer with no token where the path points.
    let stub = Stub::start(Api {
        token: (200, r#"{"token_type":"bearer"}"#.to_string()),
        api_status: None,
    });
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
        ]),
    );
    assert_eq!(o.code, Some(1));
    assert!(
        o.verdict()
            .ends_with("the token endpoint answered HTTP 200 with no string at .access_token"),
        "{}",
        o.verdict()
    );
}

// ── rotation ─────────────────────────────────────────────────────────────────

#[test]
fn a_rotated_refresh_token_is_written_back_to_its_line_and_nothing_else_changes() {
    let stub = Stub::start(Api {
        token: token_ok(&format!(r#","refresh_token":"{}""#, NEW_RT)),
        api_status: None,
    });
    let f = Fixture::new();
    let smoke = f.scratch.path().join("smoke.env");
    let before = format!(
        "# shared smoke file\nOTHER=keep # me\n\n  export GITEA_TOKEN_OAUTH_REFRESH_TOKEN=\"{rt}\"\r\nGITEA_TOKEN_OAUTH_CLIENT_ID={id}\nGITEA_TOKEN_OAUTH_CLIENT_SECRET='{secret}'\nGITEA_TOKEN_OAUTH_TOKEN_URL={url}\n# GITEA_TOKEN_OAUTH_REFRESH_TOKEN={rt}\nLAST=no-newline",
        rt = RT,
        id = CLIENT_ID,
        secret = CLIENT_SECRET,
        url = stub.token_url()
    );
    std::fs::write(&smoke, &before).unwrap();
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    std::fs::set_permissions(&smoke, std::fs::Permissions::from_mode(0o640)).unwrap();
    let ino = std::fs::metadata(&smoke).unwrap().ino();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains(&format!(
        "live: credential: the refresh token rotated; saved the new GITEA_TOKEN_OAUTH_REFRESH_TOKEN to {} (value not shown)",
        smoke.display()
    )), "{}", o.stdout);
    let after = std::fs::read_to_string(&smoke).unwrap();
    let expected = before.replacen(&format!("\"{}\"\r", RT), &format!("\"{}\"\r", NEW_RT), 1);
    assert_ne!(expected, before);
    assert_eq!(after, expected);
    let meta = std::fs::metadata(&smoke).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    assert_eq!(meta.ino(), ino, "rewritten in place, never renamed over");
    assert_eq!(form(&stub.requests()[0].body)["refresh_token"], RT);

    // The next run sends the saved one.
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    let reqs = stub.requests();
    assert_eq!(form(&reqs[reqs.len() - 2].body)["refresh_token"], NEW_RT);
    // The same token again is not a rotation.
    assert!(!o.all().contains("rotated"), "{}", o.all());
}

#[test]
fn a_rotation_of_a_refresh_token_from_the_environment_is_reported_not_saved() {
    let stub = Stub::start(Api {
        token: token_ok(&format!(r#","refresh_token":"{}""#, NEW_RT)),
        api_status: None,
    });
    let f = Fixture::new();
    let smoke = f.scratch.path().join("smoke.env");
    let text = format!("GITEA_TOKEN_OAUTH_TOKEN_URL={}\n", stub.token_url());
    std::fs::write(&smoke, &text).unwrap();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains("live: credential: the refresh token rotated, but GITEA_TOKEN_OAUTH_REFRESH_TOKEN came from the environment, so the new one could not be saved"), "{}", o.stdout);
    assert_eq!(std::fs::read_to_string(&smoke).unwrap(), text);
}

// ── the fallback ─────────────────────────────────────────────────────────────

#[test]
fn an_expired_pasted_token_falls_back_to_the_grant_on_401_only() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let smoke = f.scratch.path().join("smoke.env");
    std::fs::write(
        &smoke,
        format!(
            "GITEA_TOKEN={}\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\n",
            EXPIRED,
            stub.token_url(),
            RT
        ),
    )
    .unwrap();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains(&format!(
        "live: credential: GITEA_TOKEN from credentials file {} was rejected (HTTP 401); trying oauth refresh_token grant (GITEA_TOKEN_OAUTH_TOKEN_URL)",
        smoke.display()
    )), "{}", o.stdout);
    let reqs = stub.requests();
    let seen: Vec<(String, String)> = reqs
        .iter()
        .map(|r| (r.method.clone(), r.path.clone()))
        .collect();
    assert_eq!(
        seen,
        vec![
            ("GET".to_string(), "/api/v1/user".to_string()),
            ("POST".to_string(), "/token".to_string()),
            ("GET".to_string(), "/api/v1/user".to_string()),
        ]
    );
    assert_eq!(
        reqs[0].headers["authorization"],
        format!("token {}", EXPIRED)
    );

    // A 403 is not a reason to move on: the pasted token stays, and the
    // check reports what the API said.
    let stub = Stub::start(Api {
        token: token_ok(""),
        api_status: Some(403),
    });
    std::fs::write(
        &smoke,
        format!(
            "GITEA_TOKEN={}\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\n",
            EXPIRED,
            stub.token_url(),
            RT
        ),
    )
    .unwrap();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert_eq!(stub.requests().len(), 1, "{:?}", stub.requests());
    assert_eq!(
        o.verdict(),
        "live: check: non-2xx: GET get:/user answered 403 (hint: forbidden (likely scope))"
    );
}

// ── every preflight outcome ──────────────────────────────────────────────────

#[test]
fn each_answer_is_reported_with_its_raw_status_its_hint_and_its_exit_code() {
    let f = Fixture::new();
    for (status, hint, code) in [
        (401u16, "rejected", 1),
        (403, "forbidden (likely scope)", 1),
        (429, "rate-limited", 1),
        (404, "unclassified", 1),
        (500, "unclassified", 1),
        (202, "accepted", 0),
    ] {
        let stub = Stub::start(Api {
            token: token_ok(""),
            api_status: Some(status),
        });
        let o = f.run(
            &["--check"],
            &env(&[("GITEA_BASE_URL", &stub.base()), ("GITEA_TOKEN", GOOD)]),
        );
        assert_eq!(o.code, Some(code), "{}: {}", status, o.all());
        assert!(
            o.stdout
                .contains(&format!("live: check: status {}\n", status)),
            "{}",
            o.stdout
        );
        assert!(
            o.stdout
                .contains(&format!("the status above is the fact): {}\n", hint)),
            "{}",
            o.stdout
        );
        if code == 0 {
            assert!(o.verdict().starts_with("live: check: accepted: "));
        } else {
            assert_eq!(
                o.verdict(),
                format!(
                    "live: check: non-2xx: GET get:/user answered {} (hint: {})",
                    status, hint
                )
            );
            // The body echoed the credential; the excerpt shows it redacted.
            assert!(o.stdout.contains("live: check: body {\"message\":\"credential token <redacted> was not accepted\"}"), "{}", o.stdout);
        }
    }
}

#[test]
fn unreachable_unset_and_unchecked_are_distinct_outcomes() {
    let f = Fixture::new();
    // A port nothing listens on.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let base = format!("http://127.0.0.1:{}/api/v1", closed);
    let o = f.run(
        &["--check"],
        &env(&[("GITEA_BASE_URL", &base), ("GITEA_TOKEN", GOOD)]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o
        .stdout
        .contains("live: check: status none (curl exit 7: the connection was refused or failed)"));
    assert!(o
        .stdout
        .contains("live: check: HINT (a hint, not a verdict): unreachable"));
    assert_eq!(
        o.verdict(),
        "live: check: unreachable: GET get:/user got no answer (curl exit 7: the connection was refused or failed)"
    );

    let o = f.run(&["--check"], &env(&[("GITEA_BASE_URL", &base)]));
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert_eq!(
        o.verdict(),
        "live: check: unset: GITEA_TOKEN is not set and no provider is configured (GITEA_TOKEN_CMD, GITEA_TOKEN_OAUTH_TOKEN_URL)"
    );
    assert!(
        o.argv.lines().all(|l| !l.starts_with("curl")),
        "unset sends nothing: {}",
        o.argv
    );

    // No selected GET needs nothing: the credential is present, unchecked.
    for op in ["get:/user", "get:/version", "get:/repos/search"] {
        let _ = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
            .args(["selection", "set"])
            .arg(f.ws.path())
            .args(["--op", op, "--include", "false"])
            .output()
            .unwrap();
    }
    let cand = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .args(["live-check", "candidate"])
        .arg(f.ws.path())
        .output()
        .unwrap();
    let cand = String::from_utf8_lossy(&cand.stdout).to_string();
    assert!(cand.contains("CHECK_OPERATION=''"), "{}", cand);
    let o = f.run(
        &["--check"],
        &env(&[("GITEA_BASE_URL", &base), ("GITEA_TOKEN", GOOD)]),
    );
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.verdict().starts_with(
            "live: check: unchecked: GITEA_TOKEN is present (from environment) but unchecked: "
        ),
        "{}",
        o.verdict()
    );
    assert!(
        o.argv.lines().all(|l| !l.starts_with("curl")),
        "nothing to send: {}",
        o.argv
    );
}

#[test]
fn a_template_with_no_credential_variable_is_checked_with_no_credential() {
    let stub = Stub::start(Api {
        token: token_ok(""),
        api_status: Some(200),
    });
    let f = Fixture::new();
    let template = std::fs::read_to_string(f.file("template.yaml")).unwrap();
    let cut = template.find("  - name: AUTH_EXPR").unwrap();
    f.write("template.yaml", &template[..cut]);
    let o = f.run(&["--check"], &env(&[("GITEA_BASE_URL", &stub.base())]));
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains(
        "live: check: credential variable none (the template's AUTH_EXPR names no variable)"
    ));
    assert!(o.stdout.contains("no credential\n"), "{}", o.stdout);
    assert_eq!(
        o.verdict(),
        "live: check: accepted: GET get:/user answered 200 with no credential, which the template names none of"
    );
    assert!(!stub.requests()[0].headers.contains_key("authorization"));
}

#[test]
fn json_puts_one_object_on_stdout_and_the_lines_on_stderr() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let o = f.run(
        &["--check", "--json"],
        &env(&[("GITEA_BASE_URL", &stub.base()), ("GITEA_TOKEN", GOOD)]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    let v: serde_json::Value = serde_json::from_str(&o.stdout).expect(&o.stdout);
    assert_eq!(v["outcome"], "accepted");
    assert_eq!(v["exit"], 0);
    assert_eq!(v["status"], 200);
    assert_eq!(v["hint"], "accepted");
    assert_eq!(v["variable"], "GITEA_TOKEN");
    assert_eq!(v["provider"], "environment");
    assert_eq!(v["operation"], "get:/user");
    assert_eq!(v["carrier"], "header");
    assert_eq!(v["carrier_name"], "Authorization");
    assert!(o.stderr.contains("live: check: accepted: "));

    let o = f.run(
        &["--check", "--json"],
        &env(&[("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(3));
    let v: serde_json::Value = serde_json::from_str(&o.stdout).expect(&o.stdout);
    assert_eq!(v["outcome"], "unset");
    assert_eq!(v["exit"], 3);
    assert!(v["status"].is_null());
}

#[test]
fn check_and_record_do_not_combine() {
    let f = Fixture::new();
    let o = f.run(&["--check", "--record"], &[]);
    assert_eq!(o.code, Some(2), "{}", o.all());
    assert!(o.stderr.contains("does not combine with --record"));
}

// ── the plain run ────────────────────────────────────────────────────────────

#[test]
fn a_plain_run_names_unset_and_a_failed_provider_apart_and_both_are_not_run() {
    let f = Fixture::new().plain();
    let o = f.run(&[], &[]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.stdout.contains("live: credential-unset: GITEA_TOKEN is not set, and no provider is configured for it (GITEA_TOKEN_CMD, GITEA_TOKEN_OAUTH_TOKEN_URL) — skipping live smoke (not_run)\n"), "{}", o.stdout);

    let o = f.run(&[], &env(&[("GITEA_TOKEN_CMD", "exit 9")]));
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.stdout.contains("live: credential-provider-failed: GITEA_TOKEN from command GITEA_TOKEN_CMD: GITEA_TOKEN_CMD exited 9 (its output is not shown) — skipping live smoke (not_run)\n"), "{}", o.stdout);
}

#[test]
fn a_plain_run_with_an_expired_pasted_token_and_refresh_variables_just_runs() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new().plain();
    let smoke = f.scratch.path().join("smoke.env");
    std::fs::write(
        &smoke,
        format!(
            "GITEA_TOKEN={}\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\nGITEA_TOKEN_OAUTH_CLIENT_ID={}\nGITEA_TOKEN_OAUTH_CLIENT_SECRET={}\n",
            EXPIRED,
            stub.token_url(),
            RT,
            CLIENT_ID,
            CLIENT_SECRET
        ),
    )
    .unwrap();
    let o = f.run(
        &[],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains("was rejected (HTTP 401); trying oauth refresh_token grant"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("live: credential GITEA_TOKEN from oauth refresh_token grant (GITEA_TOKEN_OAUTH_TOKEN_URL) (value not shown)\n"), "{}", o.stdout);
    assert!(o.stdout.contains("PASS: ping (read)"), "{}", o.stdout);
    let seen: Vec<String> = stub.requests().iter().map(|r| r.path.clone()).collect();
    assert_eq!(seen, vec!["/api/v1/user", "/token"]);
}

#[test]
fn a_plain_run_with_only_the_environment_prints_what_it_always_did() {
    let f = Fixture::new().plain();
    let o = f.run(&[], &env(&[("GITEA_TOKEN", GOOD)]));
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert_eq!(
        o.stdout,
        "live: Apollo Router 2.17.0 against the real API, 1 case(s)\nPASS: ping (read)\nlive: 1 passed, 0 failed, 0 excluded\n"
    );
}

// ── the leak checks are load-bearing ─────────────────────────────────────────

#[test]
fn the_argument_log_records_every_shimmed_tool_so_its_check_can_fail() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    for tool in [
        "curl\0",
        "jq\0",
        "bin\0live-check\0candidate\0",
        "bin\0live-check\0excerpt\0",
    ] {
        assert!(
            o.argv.contains(tool),
            "{:?} was not recorded: {}",
            tool,
            o.argv.replace('\0', " ")
        );
    }
    // And the check itself trips on a value that is there.
    let planted = Out {
        code: None,
        stdout: String::new(),
        stderr: String::new(),
        argv: format!("curl\0-H\0Authorization: token {}\0\n", GOOD),
        env: String::new(),
    };
    assert!(std::panic::catch_unwind(|| assert_no_secret(&planted)).is_err());
}

// ── hardening ────────────────────────────────────────────────────────────────

#[test]
fn a_rotated_refresh_token_is_saved_even_when_the_access_token_is_not_found() {
    let stub = Stub::start(Api {
        token: (
            200,
            format!(
                r#"{{"data":{{"token":"{}"}},"refresh_token":"{}"}}"#,
                GOOD, NEW_RT
            ),
        ),
        api_status: None,
    });
    let f = Fixture::new();
    let smoke = f.scratch.path().join("smoke.env");
    let before = format!(
        "GITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\n",
        stub.token_url(),
        RT
    );
    std::fs::write(&smoke, &before).unwrap();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.verdict().ends_with("with no string at .access_token"),
        "{}",
        o.verdict()
    );
    assert!(
        o.stdout
            .contains("the refresh token rotated; saved the new GITEA_TOKEN_OAUTH_REFRESH_TOKEN"),
        "{}",
        o.stdout
    );
    assert_eq!(
        std::fs::read_to_string(&smoke).unwrap(),
        before.replace(RT, NEW_RT)
    );
}

/// The rewrite of a credentials file: a held lock or a failed temporary
/// write leaves the file byte-identical and says so; a saved one leaves no
/// temporary file or lock behind.
#[test]
fn a_rewrite_that_cannot_complete_leaves_the_file_as_it_was() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let stub = Stub::start(Api {
        token: token_ok(&format!(r#","refresh_token":"{}""#, NEW_RT)),
        api_status: None,
    });
    let f = Fixture::new();
    let dir = f.scratch.path().join("creds");
    std::fs::create_dir_all(&dir).unwrap();
    let smoke = dir.join("smoke.env");
    let before = format!(
        "# keep\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\n",
        stub.token_url(),
        RT
    );
    let run = || {
        f.run(
            &["--check"],
            &env(&[
                ("GITEA_BASE_URL", &stub.base()),
                ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
            ]),
        )
    };
    // Another run holds the lock.
    std::fs::write(&smoke, &before).unwrap();
    std::fs::create_dir(dir.join("smoke.env.lock")).unwrap();
    let o = run();
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains("failed: another run holds its lock"),
        "{}",
        o.stdout
    );
    assert_eq!(std::fs::read_to_string(&smoke).unwrap(), before);
    assert!(
        dir.join("smoke.env.lock").exists(),
        "someone else's lock is left alone"
    );
    std::fs::remove_dir(dir.join("smoke.env.lock")).unwrap();
    // The temporary file cannot be created: the directory is read-only.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let o = run();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        o.stdout.contains("failed; the file is unchanged"),
        "{}",
        o.stdout
    );
    assert_eq!(std::fs::read_to_string(&smoke).unwrap(), before);
    // The lock is taken but the temporary file cannot be written: mktemp
    // hands back a read-only file. The original is untouched and nothing
    // is left beside it.
    let real_mktemp = which("mktemp");
    executable(
        &f.bin.path().join("mktemp"),
        &format!(
            r#"t="$({real} "$@")" || exit 1; case "$*" in *.live-env.*) chmod 444 "$t" ;; esac; echo "$t""#,
            real = real_mktemp
        ),
    );
    let o = run();
    std::fs::remove_file(f.bin.path().join("mktemp")).unwrap();
    assert!(
        o.stdout.contains("failed; the file is unchanged"),
        "{}",
        o.stdout
    );
    assert_eq!(std::fs::read_to_string(&smoke).unwrap(), before);
    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        left,
        vec!["smoke.env".to_string()],
        "the temporary file or the lock was left"
    );
    // And saved: nothing left beside the file.
    let o = run();
    assert!(o.stdout.contains("saved the new"), "{}", o.stdout);
    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["smoke.env".to_string()]);
}

/// No child process inherits a grant secret, a rotated token or a value
/// the API refused. The secrets come from a named file, so they are in no
/// child's environment unless live.sh puts them there.
#[test]
fn no_child_environment_holds_a_grant_secret_or_a_refused_value() {
    let stub = Stub::start(Api {
        token: token_ok(&format!(r#","refresh_token":"{}""#, NEW_RT)),
        api_status: None,
    });
    let f = Fixture::new().plain();
    let smoke = f.scratch.path().join("smoke.env");
    let forbidden = [EXPIRED, RT, NEW_RT, CLIENT_SECRET];
    let check = |o: &Out, label: &str| {
        assert!(
            o.env.contains("=== "),
            "{}: no child recorded its environment",
            label
        );
        for s in forbidden {
            for form in [s.to_string(), fe(s)] {
                assert!(
                    !o.env.contains(&form),
                    "{}: a child's environment holds {}:\n{}",
                    label,
                    form,
                    o.env
                );
            }
        }
    };
    // 1. The refused file value, then the grant (which rotates).
    std::fs::write(
        &smoke,
        format!(
            "GITEA_TOKEN={}\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\nGITEA_TOKEN_OAUTH_CLIENT_ID={}\nGITEA_TOKEN_OAUTH_CLIENT_SECRET={}\n",
            EXPIRED, stub.token_url(), RT, CLIENT_ID, CLIENT_SECRET
        ),
    )
    .unwrap();
    let e = env(&[
        ("GITEA_BASE_URL", &stub.base()),
        ("GRAPHOS_FACTORY_CORE_LIVE_ENV", smoke.to_str().unwrap()),
    ]);
    let o = f.run(&[], &e);
    assert_eq!(o.code, Some(0), "{}", o.all());
    for child in ["=== curl", "=== jq", "=== bin", "=== rover", "=== router"] {
        assert!(o.env.contains(child), "{} not recorded", child);
    }
    // The router does get the settled value: it is what AUTH_EXPR reads.
    assert!(o.env.contains(&format!("GITEA_TOKEN={}", GOOD)));
    check(&o, "plain run, grant");
    let o = f.run(&["--check"], &e);
    check(&o, "--check, grant");
    // 2. The refused file value, then a command: the command's own
    // environment holds neither the refused value nor the grant's secrets.
    let token_file = f.scratch.path().join("token");
    std::fs::write(&token_file, GOOD).unwrap();
    std::fs::write(
        &smoke,
        format!(
            "GITEA_TOKEN={}\nGITEA_TOKEN_CMD=cat {}\nGITEA_TOKEN_OAUTH_TOKEN_URL={}\nGITEA_TOKEN_OAUTH_REFRESH_TOKEN={}\nGITEA_TOKEN_OAUTH_CLIENT_SECRET={}\n",
            EXPIRED, token_file.display(), stub.token_url(), RT, CLIENT_SECRET
        ),
    )
    .unwrap();
    let o = f.run(&[], &e);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.env.contains("=== sh"), "the command's sh not recorded");
    assert!(
        !o.env.contains("GITEA_TOKEN_CMD="),
        "the command line was exported"
    );
    check(&o, "plain run, command");
}

#[test]
fn a_hostile_curlrc_is_not_read() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let home = f.scratch.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let trace = f.scratch.path().join("trace.txt");
    std::fs::write(
        home.join(".curlrc"),
        format!("trace-ascii = \"{}\"\nverbose\n", trace.display()),
    )
    .unwrap();
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        !trace.exists(),
        "~/.curlrc was read: a trace of the requests was written"
    );
    for line in o.argv.lines().filter(|l| l.starts_with("curl\0")) {
        assert!(
            line.starts_with("curl\0-q\0"),
            "-q is not curl's first argument: {:?}",
            line
        );
    }
}

#[test]
fn the_destination_is_named_first_and_plain_http_elsewhere_is_refused() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    let o = f.run(
        &["--check"],
        &env(&[("GITEA_BASE_URL", &stub.base()), ("GITEA_TOKEN", GOOD)]),
    );
    let dest = format!("live: check: destination http://127.0.0.1:{}\n", stub.port);
    let at = o.stdout.find(&dest).expect(&o.stdout);
    assert!(at < o.stdout.find("live: check: request GET").unwrap());
    assert!(
        at < o.stdout.find("live: check: provider ").unwrap(),
        "named before any provider runs"
    );

    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", "http://api.example.invalid:8080/api/v1"),
            ("GITEA_TOKEN", GOOD),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o
        .stdout
        .contains("live: check: destination http://api.example.invalid:8080\n"));
    assert_eq!(
        o.verdict(),
        "live: check: insecure-destination: refusing to send GITEA_TOKEN over plain http to http://api.example.invalid:8080; without TLS only localhost, 127.0.0.1 and [::1] are sent a credential"
    );
    assert!(o.argv.lines().all(|l| !l.starts_with("curl")), "{}", o.argv);

    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            (
                "GITEA_TOKEN_OAUTH_TOKEN_URL",
                "http://login.example.invalid/token",
            ),
            ("GITEA_TOKEN_OAUTH_REFRESH_TOKEN", RT),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.verdict().ends_with("GITEA_TOKEN_OAUTH_TOKEN_URL is plain http to http://login.example.invalid; a grant goes over https unless the endpoint is localhost, 127.0.0.1 or [::1]"), "{}", o.verdict());
    assert!(o.argv.lines().all(|l| !l.starts_with("curl")), "{}", o.argv);
}

#[test]
fn a_broken_provider_is_reported_even_with_no_request_to_send() {
    let f = Fixture::new();
    for op in ["get:/user", "get:/version", "get:/repos/search"] {
        let _ = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
            .args(["selection", "set"])
            .arg(f.ws.path())
            .args(["--op", op, "--include", "false"])
            .output()
            .unwrap();
    }
    let o = f.run(&["--check"], &env(&[("GITEA_TOKEN_CMD", "exit 5")]));
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.verdict().starts_with(
            "live: check: provider-failed: command GITEA_TOKEN_CMD: GITEA_TOKEN_CMD exited 5"
        ),
        "{}",
        o.verdict()
    );
}

#[test]
fn a_line_break_is_a_configuration_error_not_an_unreachable_api() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new();
    // In the credential: refused where it was obtained.
    let o = f.run(
        &["--check"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN", "abc\rdef-ghi-jkl"),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert_eq!(
        o.verdict(),
        "live: check: provider-failed: environment: the value holds a line break, which no header can carry"
    );
    // In a header the schema declares.
    let schema = std::fs::read_to_string(f.file("gitea.graphql")).unwrap();
    f.write(
        "gitea.graphql",
        &schema.replace(
            r#"{ name: "Accept", value: "application/json" }"#,
            "{ name: \"Accept\", value: \"application/json\rX-Evil: 1\" }",
        ),
    );
    let o = f.run(
        &["--check"],
        &env(&[("GITEA_BASE_URL", &stub.base()), ("GITEA_TOKEN", GOOD)]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert_eq!(
        o.verdict(),
        "live: check: config-error: the request cannot be written: a header the schema declares, the URL or the credential holds a line break"
    );
    assert!(stub.requests().is_empty());
}
