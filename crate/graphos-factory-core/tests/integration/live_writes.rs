//! `live.sh --writes`, `--cleanup` and the binary behind them
//! (`live-writes`), against a copy of pilots/graphos/gitea given a delete
//! and an edit mutation.
//!
//! A local listener plays both the API and the router: `GET /api/v1/user` is
//! the preflight (real curl, `-K -`), and `POST /graphql` is the router,
//! which the curl shim forwards every query to. The listener turns each
//! GraphQL document into the upstream request a router would send (method
//! and path, as the connector maps it) and keeps a journal of them, so
//! "nothing was written" is asserted on what the API received, not on the
//! script's output.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

const TOKEN: &str = "liveWriteTok3n-0123456789abcdef";
const LOGIN: &str = "fixture";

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

fn executable(f: &Path, body: &str) {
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

// ── the API and the router ───────────────────────────────────────────────────

/// One request the API received: what the router would have sent upstream.
#[derive(Clone, Debug, PartialEq)]
struct Upstream {
    method: String,
    path: String,
}

#[derive(Default)]
struct Behaviour {
    /// The edit (a step) answers an error.
    fail_edit: bool,
    /// The create answers an error and no data.
    fail_create: bool,
    /// The create answers data with no issue number (a refusal).
    refuse_create: bool,
    /// The delete (the cleanup) answers an error.
    fail_delete: bool,
    /// The edit takes this long, so a signal can arrive during it.
    slow_edit_ms: u64,
    /// The login the identity case reads.
    login: String,
    /// The root field of the last query routed.
    last_field: String,
    /// What WireMock's journal holds after a create (`--record`).
    create_journal: String,
}

struct Api {
    port: u16,
    journal: Arc<Mutex<Vec<Upstream>>>,
    behaviour: Arc<Mutex<Behaviour>>,
}

impl Api {
    fn start() -> Api {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let journal: Arc<Mutex<Vec<Upstream>>> = Arc::default();
        let behaviour = Arc::new(Mutex::new(Behaviour {
            login: LOGIN.to_string(),
            ..Behaviour::default()
        }));
        let (j, b) = (journal.clone(), behaviour.clone());
        std::thread::spawn(move || {
            let next = Arc::new(Mutex::new(7u64));
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let (j, b, next) = (j.clone(), b.clone(), next.clone());
                std::thread::spawn(move || {
                    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                    let Some((method, path, headers, body)) = read_request(&mut s) else {
                        return;
                    };
                    let (status, answer) = if path == "/graphql" {
                        (200, route(&body, &j, &b, &next))
                    } else if path == "/__journal" {
                        // WireMock's journal for the case just sent.
                        let b = b.lock().unwrap();
                        if b.last_field == "gitea_createIssue" && !b.create_journal.is_empty() {
                            (200, b.create_journal.clone())
                        } else {
                            (200, r#"{"requests":[],"meta":{"total":0}}"#.to_string())
                        }
                    } else {
                        // The preflight, a real request to the API.
                        j.lock().unwrap().push(Upstream {
                            method: method.clone(),
                            path: path.clone(),
                        });
                        if headers
                            .to_lowercase()
                            .contains(&format!("authorization: token {}", TOKEN).to_lowercase())
                        {
                            (
                                200,
                                format!(r#"{{"id":1,"login":"{}"}}"#, b.lock().unwrap().login),
                            )
                        } else {
                            (401, r#"{"message":"bad credential"}"#.to_string())
                        }
                    };
                    let _ = write!(
                        s,
                        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status,
                        answer.len(),
                        answer
                    );
                });
            }
        });
        Api {
            port,
            journal,
            behaviour,
        }
    }
    fn base(&self) -> String {
        format!("http://127.0.0.1:{}/api/v1", self.port)
    }
    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
    fn journal(&self) -> Vec<Upstream> {
        self.journal.lock().unwrap().clone()
    }
    /// Every request that is not a read.
    fn writes(&self) -> Vec<Upstream> {
        self.journal()
            .into_iter()
            .filter(|u| u.method != "GET")
            .collect()
    }
}

fn read_request(s: &mut std::net::TcpStream) -> Option<(String, String, String, String)> {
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
    let first: Vec<&str> = head.lines().next()?.split(' ').collect();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some((
        first.first()?.to_string(),
        first.get(1)?.to_string(),
        head,
        String::from_utf8_lossy(&buf[head_end..]).to_string(),
    ))
}

/// The router: the document's root field, its arguments (literals and
/// variables), the upstream request the connector would send, and data.
fn route(
    body: &str,
    journal: &Mutex<Vec<Upstream>>,
    behaviour: &Mutex<Behaviour>,
    next: &Mutex<u64>,
) -> String {
    let req: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let query = req["query"].as_str().unwrap_or("").to_string();
    if query.matches('{').count() != query.matches('}').count() {
        return r#"{"errors":[{"message":"syntax error"}]}"#.to_string();
    }
    let vars = req["variables"].clone();
    let field = regex::Regex::new(r"(gitea_[A-Za-z]+)")
        .unwrap()
        .captures(&query)
        .map(|m| m[1].to_string())
        .unwrap_or_default();
    let arg = |name: &str| -> String {
        let re = regex::Regex::new(&format!(
            r#"\b{}\s*:\s*(?:"([^"]*)"|\$([A-Za-z_]+)|(\d+))"#,
            name
        ))
        .unwrap();
        match re.captures(&query) {
            Some(m) if m.get(1).is_some() => m[1].to_string(),
            Some(m) if m.get(2).is_some() => match &vars[&m[2]] {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            },
            Some(m) => m[3].to_string(),
            None => String::new(),
        }
    };
    let log = |method: &str, path: String| {
        journal.lock().unwrap().push(Upstream {
            method: method.to_string(),
            path,
        })
    };
    let mut b = behaviour.lock().unwrap();
    b.last_field = field.clone();
    match field.as_str() {
        "gitea_currentUser" => {
            log("GET", "/api/v1/user".into());
            format!(
                r#"{{"data":{{"gitea_currentUser":{{"login":"{}"}}}}}}"#,
                b.login
            )
        }
        "gitea_version" => {
            log("GET", "/api/v1/version".into());
            r#"{"data":{"gitea_version":"1.25.0"}}"#.to_string()
        }
        "gitea_listIssues" => {
            log(
                "GET",
                format!("/api/v1/repos/{}/{}/issues", arg("owner"), arg("repo")),
            );
            r#"{"data":{"gitea_listIssues":[{"number":"1"}]}}"#.to_string()
        }
        "gitea_createIssue" => {
            log(
                "POST",
                format!("/api/v1/repos/{}/{}/issues", arg("owner"), arg("repo")),
            );
            if b.fail_create {
                return r#"{"errors":[{"message":"create refused"}]}"#.to_string();
            }
            if b.refuse_create {
                return r#"{"data":{"gitea_createIssue":{"number":null,"title":null}}}"#
                    .to_string();
            }
            let mut n = next.lock().unwrap();
            let id = *n;
            *n += 1;
            format!(
                r#"{{"data":{{"gitea_createIssue":{{"number":"{}","title":"{}"}}}}}}"#,
                id,
                arg("title")
            )
        }
        "gitea_editIssue" => {
            let (fail, slow) = (b.fail_edit, b.slow_edit_ms);
            drop(b);
            if slow > 0 {
                std::thread::sleep(std::time::Duration::from_millis(slow));
            }
            log(
                "PATCH",
                format!(
                    "/api/v1/repos/{}/{}/issues/{}",
                    arg("owner"),
                    arg("repo"),
                    arg("index")
                ),
            );
            if fail {
                r#"{"errors":[{"message":"edit refused"}]}"#.to_string()
            } else {
                format!(
                    r#"{{"data":{{"gitea_editIssue":{{"number":"{}","title":"{}"}}}}}}"#,
                    arg("index"),
                    arg("title")
                )
            }
        }
        "gitea_deleteIssue" => {
            log(
                "DELETE",
                format!(
                    "/api/v1/repos/{}/{}/issues/{}",
                    arg("owner"),
                    arg("repo"),
                    arg("index")
                ),
            );
            if b.fail_delete {
                r#"{"errors":[{"message":"delete refused"}]}"#.to_string()
            } else {
                r#"{"data":{"gitea_deleteIssue":true}}"#.to_string()
            }
        }
        _ => r#"{"errors":[{"message":"unknown field"}]}"#.to_string(),
    }
}

// ── the workspace ────────────────────────────────────────────────────────────

/// The schema's two extra mutations: an edit and a delete of one issue.
const EXTRA_MUTATIONS: &str = r#"
  gitea_editIssue(owner: String!, repo: String!, index: ID!, title: String): Gitea_Issue
    @connect(
      source: "gitea"
      http: {
        PATCH: "/repos/{$args.owner}/{$args.repo}/issues/{$args.index}"
        body: """
        title: $args.title
        """
      }
      selection: "number title"
    )
  gitea_deleteIssue(owner: String!, repo: String!, index: ID!): Boolean
    @connect(
      source: "gitea"
      http: { DELETE: "/repos/{$args.owner}/{$args.repo}/issues/{$args.index}" }
      selection: "$(true)"
    )
"#;

const LIFECYCLE_YAML: &str = r#"cases:
  - name: current_user
    safety: read
  - name: version
    safety: read
  - name: create_issue
    safety: write
    require: .data.gitea_createIssue.title == "Live write"
  - name: rename_issue
    safety: write
    variables:
      index: {from: create_issue, path: .data.gitea_createIssue.number}
  - name: delete_issue
    safety: write
    variables:
      index: {from: create_issue, path: .data.gitea_createIssue.number}
writes:
  target: scratch
  identity: {from: current_user, path: .data.gitea_currentUser.login}
  scope:
    - {argument: owner, value: sf-scratch}
lifecycles:
  - name: issue
    create: create_issue
    id: .data.gitea_createIssue.number
    steps: [rename_issue]
    cleanup: delete_issue
exclusions: []
"#;

struct Ws {
    dir: tempfile::TempDir,
    bin: tempfile::TempDir,
    scratch: tempfile::TempDir,
    /// The base URL the plan is computed for (the API the run talks to).
    base: std::cell::RefCell<String>,
}

struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Out {
    fn all(&self) -> String {
        format!("{}\n--- stderr\n{}", self.stdout, self.stderr)
    }
}

fn bare() -> &'static str {
    env!("CARGO_BIN_EXE_graphos-factory-bare")
}

impl Ws {
    fn new(live_yaml: &str) -> Ws {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&repo().join("pilots/graphos/gitea"), dir.path());
        // The pilot carries its own approved write target and plan; each
        // test declares its own, and two approved targets are refused.
        for e in std::fs::read_dir(dir.path().join(".factory/decisions")).unwrap() {
            let p = e.unwrap().path();
            let t = std::fs::read_to_string(&p).unwrap();
            if t.contains("\"write_target\"") || t.contains("\"write_plan_hash\"") {
                std::fs::remove_file(&p).unwrap();
            }
        }
        // The edit and the delete, in the schema and the selection.
        let sdl_path = dir.path().join("gitea.graphql");
        let sdl = std::fs::read_to_string(&sdl_path).unwrap();
        let at = sdl.find("type Mutation {").expect("a Mutation type") + "type Mutation {".len();
        let sdl = format!("{}{}{}", &sdl[..at], EXTRA_MUTATIONS, &sdl[at..]);
        std::fs::write(&sdl_path, sdl).unwrap();
        let sel_path = dir.path().join(".factory/selection.yaml");
        let sel = std::fs::read_to_string(&sel_path)
            .unwrap()
            .replace(
                r#"  "delete:/repos/{owner}/{repo}/issues/{index}": { include: false, reason: "pilot scope (D-0001)" }"#,
                r#"  "delete:/repos/{owner}/{repo}/issues/{index}": { include: true, graphql: { root: mutation, name: deleteIssue } }"#,
            )
            .replace(
                r#"  "patch:/repos/{owner}/{repo}/issues/{index}": { include: false, reason: "pilot scope (D-0001)" }"#,
                r#"  "patch:/repos/{owner}/{repo}/issues/{index}": { include: true, graphql: { root: mutation, name: editIssue } }"#,
            );
        assert!(sel.contains("name: deleteIssue") && sel.contains("name: editIssue"));
        std::fs::write(&sel_path, sel).unwrap();
        let docs = [
            ("current_user", "query { gitea_currentUser { login } }"),
            ("version", "query { gitea_version }"),
            (
                "create_issue",
                r#"mutation { gitea_createIssue(owner: "sf-scratch", repo: "scratch", title: "Live write") { number title } }"#,
            ),
            (
                "rename_issue",
                r#"mutation($index: ID!) { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: $index, title: "Renamed") { number title } }"#,
            ),
            (
                "delete_issue",
                r#"mutation($index: ID!) { gitea_deleteIssue(owner: "sf-scratch", repo: "scratch", index: $index) }"#,
            ),
            (
                "list_issues",
                r#"query { gitea_listIssues(owner: "sf-scratch", repo: "scratch", state: open, type: issues) { number } }"#,
            ),
        ];
        for (name, text) in docs {
            std::fs::write(
                dir.path().join(format!("tests/live/{}.graphql", name)),
                format!("{}\n", text),
            )
            .unwrap();
        }
        std::fs::write(dir.path().join("tests/live.yaml"), live_yaml).unwrap();

        let bin = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let real_curl = which("curl");
        // curl: the preflight (`-K -`) goes to the real curl; a query to the
        // router is forwarded to the listener's /graphql; the health check
        // answers once the router stand-in has started.
        executable(
            &bin.path().join("curl"),
            &format!(
                r#"case "$*" in
  "-q -K -") exec {real} -q -K - ;;
  *"/health"*) exit 0 ;;
  *"-X DELETE "*"/__admin/requests"*) echo reset >> "$SCRATCH/calls"; exit 0 ;;
  *"-X POST "*"/__admin/mappings"*) cat > "$SCRATCH/mapping.json"; exit 0 ;;
  *"127.0.0.1:"*"/__admin/requests"*) exec {real} -sf "$API_JOURNAL" ;;
  *"127.0.0.1:"*"/__admin/"*) grep -q '^java' "$SCRATCH/calls" 2>/dev/null ;;
  *"-X POST"*"localhost:"*) exec {real} -sf -X POST -H 'content-type: application/json' -d @- "$API_GRAPHQL" ;;
  *) exit 7 ;;
esac"#,
                real = real_curl
            ),
        );
        // rover keeps a copy of the schema it was asked to compose.
        executable(
            &bin.path().join("rover"),
            r#"f="$(sed -n 's/^ *file: *//p' "$4" | head -1)"; cp "$f" "$SCRATCH/rendered.graphql"
echo 'type Query { ok: Int }'"#,
        );
        executable(
            &bin.path().join("java"),
            r#"echo "java $*" >> "$SCRATCH/calls"; exec sleep 30"#,
        );
        let cache = scratch.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        executable(&cache.join("router-2.17.0"), "exec sleep 30");
        std::fs::write(cache.join("wiremock-standalone-3.13.2.jar"), "").unwrap();
        Ws {
            dir,
            bin,
            scratch,
            base: std::cell::RefCell::new("http://127.0.0.1:1/api/v1".to_string()),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn command(&self, api: &Api, args: &[&str]) -> Command {
        let mut c = Command::new("bash");
        c.arg(Path::new(env!("GRAPHOS_FACTORY_CORE_SCRIPTS_DIR")).join("live.sh"))
            .arg(self.path())
            .args(args)
            .env_clear()
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.bin.path().display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("HOME", self.scratch.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GRAPHOS_FACTORY_CORE_BIN", bare())
            .env(
                "GRAPHOS_FACTORY_CORE_CACHE",
                self.scratch.path().join("cache"),
            )
            .env("ROUTER_VERSION", "2.17.0")
            .env("APOLLO_ELV2_LICENSE", "accept")
            .env("SCRATCH", self.scratch.path())
            .env(
                "API_GRAPHQL",
                format!("http://127.0.0.1:{}/graphql", api.port),
            )
            .env(
                "API_JOURNAL",
                format!("http://127.0.0.1:{}/__journal", api.port),
            )
            .env("GITEA_TOKEN", TOKEN)
            .env("GITEA_BASE_URL", api.base());
        c
    }

    fn run(&self, api: &Api, args: &[&str]) -> Out {
        self.run_with(api, args, |_| {})
    }

    fn run_with(&self, api: &Api, args: &[&str], edit: impl Fn(&mut Command)) -> Out {
        let mut c = self.command(api, args);
        edit(&mut c);
        let o = c.output().unwrap();
        let out = Out {
            code: o.status.code(),
            stdout: String::from_utf8_lossy(&o.stdout).to_string(),
            stderr: String::from_utf8_lossy(&o.stderr).to_string(),
        };
        assert!(
            !out.stdout.contains(TOKEN) && !out.stderr.contains(TOKEN),
            "the credential reached the output:\n{}",
            out.all()
        );
        out
    }

    fn binary(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let o = Command::new(bare())
            .args(args)
            .env("GITEA_BASE_URL", "http://127.0.0.1:1/api/v1")
            .output()
            .unwrap();
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stdout).to_string(),
            String::from_utf8_lossy(&o.stderr).to_string(),
        )
    }

    fn plan(&self) -> serde_json::Value {
        let o = Command::new(bare())
            .args(["live-writes", "plan"])
            .arg(self.path())
            .env("GITEA_BASE_URL", self.base.borrow().as_str())
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&o.stdout).unwrap()
    }

    fn decide(&self, extra: &[&str], by: &str) {
        self.decide_as(extra, by, "approve");
    }

    /// A consent record (add sets approve and reject), resolved by `by`
    /// with `chosen`.
    fn decide_as(&self, extra: &[&str], by: &str, chosen: &str) {
        let ws = self.path().to_string_lossy().to_string();
        let mut args = vec![
            "decisions",
            "add",
            &ws,
            "--title",
            "Live writes",
            "--resolved",
            "--chosen",
            chosen,
            "--by",
            by,
        ];
        args.extend_from_slice(extra);
        let o = Command::new(bare()).args(&args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    /// The user's target decision for `api`, as `identity`.
    fn declare_target(&self, api: &Api, identity: &str) {
        *self.base.borrow_mut() = api.base();
        let spec = format!("scratch|{}|{}", api.host(), identity);
        self.decide(&["--write-target", &spec], "user");
    }

    fn approve(&self) -> String {
        let hash = self.plan()["hash"].as_str().unwrap().to_string();
        self.decide(&["--write-plan", &hash], "user");
        hash
    }

    fn ledger(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.path().join(".factory/live-ledger.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

fn post_issue() -> Upstream {
    Upstream {
        method: "POST".into(),
        path: "/api/v1/repos/sf-scratch/scratch/issues".into(),
    }
}
fn patch(n: u64) -> Upstream {
    Upstream {
        method: "PATCH".into(),
        path: format!("/api/v1/repos/sf-scratch/scratch/issues/{}", n),
    }
}
fn delete(n: u64) -> Upstream {
    Upstream {
        method: "DELETE".into(),
        path: format!("/api/v1/repos/sf-scratch/scratch/issues/{}", n),
    }
}

/// A workspace ready to write: the target declared and the plan approved.
fn ready(api: &Api) -> Ws {
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(api, &format!("identity:{}", LOGIN));
    ws.approve();
    ws
}

// ── classification ───────────────────────────────────────────────────────────

#[test]
fn a_case_is_a_write_by_its_document_and_the_inventory_never_by_its_label() {
    let ws = Ws::new(
        "cases:\n  - name: version\n    safety: write-safe\n  - name: create_issue\n    safety: read\n  - name: list_issues\n",
    );
    let (code, out, err) = ws.binary(&["live-writes", "classify", &ws.path().to_string_lossy()]);
    assert_eq!(code, Some(0), "{}", err);
    assert_eq!(
        out,
        "version\tread\t\ncreate_issue\twrite\tits document is a mutation\nlist_issues\tread\t\n"
    );
    // A query whose operation the inventory reads as a write is a write.
    let sel = ws.path().join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&sel).unwrap();
    std::fs::write(
        &sel,
        text.replace(
            "graphql: { root: query, name: version }",
            "graphql: { root: mutation, name: version }",
        ),
    )
    .unwrap();
    let (_, out, _) = ws.binary(&["live-writes", "classify", &ws.path().to_string_lossy()]);
    assert!(
        out.starts_with("version\twrite\tget:/version: a write: not sent to a live account by a drafted suite\n"),
        "{}",
        out
    );
    // lint: the label is checked against the class, both ways.
    let (_, lint, _) = ws.binary(&["lint", &ws.path().to_string_lossy(), "--json"]);
    let lint: serde_json::Value = serde_json::from_str(&lint).unwrap();
    let rules: Vec<String> = lint["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["rule"] == "live-safety-mismatch")
        .map(|f| f["message"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(rules.len(), 1, "{:?}", rules);
    assert!(
        rules[0].starts_with("live case create_issue says `safety: read` but is a write"),
        "{:?}",
        rules
    );
}

// ── a plain run sends no write ───────────────────────────────────────────────

#[test]
fn without_writes_a_write_is_not_sent_nor_what_chains_from_it() {
    let api = Api::start();
    let ws = ready(&api);
    let o = ws.run(&api, &[]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains("PASS: current_user (read)\n"),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("PASS: version (read)\n"), "{}", o.all());
    for case in ["create_issue", "rename_issue", "delete_issue"] {
        assert!(
            o.stdout.contains(&format!(
                "NOT RUN: {} (write) — writes are not enabled for this run\n",
                case
            )),
            "{}",
            o.all()
        );
    }
    assert!(
        o.stdout
            .contains("live: 2 passed, 0 failed, 0 excluded, 3 not run\n"),
        "{}",
        o.all()
    );
    // What the API received: reads only.
    assert!(api.writes().is_empty(), "{:?}", api.journal());
    assert!(!ws.path().join(".factory/live-ledger.jsonl").exists());
}

#[test]
fn a_read_chained_from_a_write_not_run_is_not_run_and_says_why() {
    let api = Api::start();
    let ws = Ws::new(
        "cases:\n  - name: create_issue\n  - name: list_issues\n    variables:\n      x: {from: create_issue, path: .data.gitea_createIssue.number}\n",
    );
    let o = ws.run(&api, &[]);
    assert!(
        o.stdout.contains(
            "NOT RUN: list_issues (read) — it chains from create_issue, which was not run\n"
        ),
        "{}",
        o.all()
    );
    // Nothing ran at all: not_run, never a pass.
    assert!(
        o.stdout.contains("live: no case ran: 2 case(s) are writes, or chain from one, and writes are not enabled for this run (not_run)\n"),
        "{}",
        o.all()
    );
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(api.journal().is_empty(), "{:?}", api.journal());
}

// ── the full lifecycle ───────────────────────────────────────────────────────

#[test]
fn writes_run_the_lifecycle_and_remove_what_they_created() {
    let api = Api::start();
    let ws = ready(&api);
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "live: writes: target scratch {} (identity fixture), decision D-",
            api.host()
        )),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("PASS: create_issue (write)\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("live: writes: created issue 7 "),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("PASS: rename_issue (write)\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("PASS: delete_issue (write) — cleanup of issue 7\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("live: writes: 1 created, 1 removed, 0 residue, 0 left behind, 0 possibly left behind\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("live: 5 passed, 0 failed, 0 excluded\n"),
        "{}",
        o.all()
    );
    // The API saw the create, the edit of that very issue, and its delete.
    assert_eq!(api.writes(), vec![post_issue(), patch(7), delete(7)]);
    // The preflight came first, then the identity read, before any write.
    let j = api.journal();
    assert_eq!(j[0].path, "/api/v1/user");
    assert_eq!(j[1].path, "/api/v1/user");
    assert!(ws.ledger().is_empty());
    assert!(!ws.path().join(".factory/live-ledger.jsonl").exists());
}

#[test]
fn a_failed_step_still_removes_what_the_create_made() {
    let api = Api::start();
    let ws = ready(&api);
    api.behaviour.lock().unwrap().fail_edit = true;
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("FAIL: rename_issue (write) — 1 error(s):"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("PASS: delete_issue (write) — cleanup of issue 7\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue(), patch(7), delete(7)]);
    assert!(ws.ledger().is_empty());
}

#[test]
fn a_failed_cleanup_is_left_behind_kept_in_the_ledger_and_replayed_by_cleanup() {
    let api = Api::start();
    let ws = ready(&api);
    api.behaviour.lock().unwrap().fail_delete = true;
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains(
            "LEFT BEHIND: issue 7 — its cleanup delete_issue failed: 1 error(s): delete refused\n"
        ),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("live: writes: 1 created, 0 removed, 0 residue, 1 left behind, 0 possibly left behind\n"),
        "{}",
        o.all()
    );
    let ledger = ws.ledger();
    assert_eq!(ledger.len(), 1, "{:?}", ledger);
    assert_eq!(ledger[0]["lifecycle"], "issue");
    assert_eq!(ledger[0]["id"], "7");
    assert_eq!(ledger[0]["host"], api.host());
    assert_eq!(ledger[0]["identity"], LOGIN);
    assert_eq!(ledger[0]["cleanup"]["case"], "delete_issue");
    assert_eq!(
        ledger[0]["cleanup"]["variables"],
        serde_json::json!({"index": "7"})
    );
    assert!(ledger[0]["cleanup"].get("document").is_none());
    assert_eq!(ledger[0]["plan_hash"].as_str().unwrap().len(), 64);

    // The next --writes refuses to start on it, and sends nothing.
    let before = api.journal().len();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains("live: writes refused: write-ledger-not-empty — .factory/live-ledger.jsonl still names what an earlier run created and could not remove; run live.sh --cleanup first; nothing was sent\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.journal().len(), before);

    // --cleanup replays it once the API takes the delete.
    api.behaviour.lock().unwrap().fail_delete = false;
    let o = ws.run(&api, &["--cleanup"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains("PASS: delete_issue (write) — cleanup of issue 7\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("live: cleanup: 1 removed, 0 residue reported, 0 left in the ledger\n"),
        "{}",
        o.all()
    );
    assert_eq!(
        api.writes(),
        vec![post_issue(), patch(7), delete(7), delete(7)]
    );
    assert!(ws.ledger().is_empty());
    // An empty ledger: nothing to do, nothing sent.
    let before = api.journal().len();
    let o = ws.run(&api, &["--cleanup"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: cleanup: the ledger is empty; nothing to remove\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.journal().len(), before);
}

#[test]
fn cleanup_keeps_an_entry_made_for_another_target() {
    let api = Api::start();
    let ws = ready(&api);
    api.behaviour.lock().unwrap().fail_delete = true;
    ws.run(&api, &["--writes"]);
    assert_eq!(ws.ledger().len(), 1);
    // The entry names another identity than the one the API now reports.
    let f = ws.path().join(".factory/live-ledger.jsonl");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(
        &f,
        text.replace("\"identity\":\"fixture\"", "\"identity\":\"someone-else\""),
    )
    .unwrap();
    api.behaviour.lock().unwrap().fail_delete = false;
    let before = api.writes().len();
    let o = ws.run(&api, &["--cleanup"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "LEFT BEHIND: issue 7 — kept: it was created on {} as someone-else, not on this target\n",
            api.host()
        )),
        "{}",
        o.all()
    );
    assert_eq!(api.writes().len(), before);
    assert_eq!(ws.ledger().len(), 1);
}

#[test]
fn an_interrupt_during_a_step_still_removes_what_the_create_made() {
    let api = Api::start();
    let ws = ready(&api);
    api.behaviour.lock().unwrap().slow_edit_ms = 4000;
    let child = ws
        .command(&api, &["--writes"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The ledger entry is written right after the create passed; the edit
    // then takes four seconds.
    let ledger = ws.path().join(".factory/live-ledger.jsonl");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ledger.exists() {
        assert!(std::time::Instant::now() < deadline, "the create never ran");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // Long enough for the edit to have been sent on a loaded machine, and
    // well inside the four seconds it takes.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let o = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout).to_string();
    assert_eq!(o.status.code(), Some(130), "{}", stdout);
    assert!(
        stdout.contains("live: writes: the run stopped (exit 130); removing what it created\n"),
        "{}",
        stdout
    );
    assert!(
        stdout.contains("PASS: delete_issue (write) — cleanup of issue 7\n"),
        "{}",
        stdout
    );
    assert_eq!(api.writes(), vec![post_issue(), patch(7), delete(7)]);
    assert!(ws.ledger().is_empty());
}

#[test]
fn a_residue_lifecycle_reports_what_it_leaves_and_drops_the_entry() {
    let api = Api::start();
    let ws = Ws::new(&LIFECYCLE_YAML.replace(
        "    cleanup: delete_issue\n",
        "    residue: \"the issue stays in the scratch repo; it is closed by hand weekly\"\n",
    ).replace(
        "  - name: delete_issue\n    safety: write\n    variables:\n      index: {from: create_issue, path: .data.gitea_createIssue.number}\n",
        "",
    ));
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(
            "RESIDUE: issue 7 — the issue stays in the scratch repo; it is closed by hand weekly\n"
        ),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue(), patch(7)]);
    assert!(ws.ledger().is_empty());
}

// ── the refusals: nothing is sent ────────────────────────────────────────────

#[test]
fn a_target_that_does_not_match_sends_no_write() {
    // Another identity than the one the credential reaches.
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(&api, "identity:someone-else");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "live: writes refused: write-target-mismatch — this run would write to {h} (identity fixture), but decision D-",
            h = api.host()
        )),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("; nothing was written\n"), "{}", o.all());
    assert!(api.writes().is_empty(), "{:?}", api.journal());
    assert!(!o.stdout.contains("PASS: create_issue"), "{}", o.all());

    // Another host than the base URL's.
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    *ws.base.borrow_mut() = api.base();
    ws.decide(
        &[
            "--write-target",
            "scratch|gitea.example.com|identity:fixture",
        ],
        "user",
    );
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains("but decision D-")
            && o.stdout
                .contains("declares gitea.example.com (identity fixture); nothing was written"),
        "{}",
        o.all()
    );
    assert!(api.writes().is_empty(), "{:?}", api.journal());
}

#[test]
fn no_target_decision_or_an_agent_resolved_one_is_undeclared() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout.contains("live: writes refused: write-target-undeclared — no decision the user resolved with approve records a write target"),
        "{}",
        o.all()
    );
    // An agent's answer does not count, and the refusal says so.
    let spec = format!("scratch|{}|identity:fixture", api.host());
    ws.decide(&["--write-target", &spec], "agent");
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout
            .contains("does not count: it was resolved by agent, not by the user"),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty(), "{:?}", api.journal());
}

#[test]
fn an_unapproved_plan_sends_nothing_and_says_how_to_approve_it() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(&api, "identity:fixture");
    let hash = ws.plan()["hash"].as_str().unwrap().to_string();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "live: writes refused: write-plan-unapproved {} — no decision the user resolved with approve approves this plan",
            hash
        )),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains(&format!("--write-plan {}", hash)),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("--by user"), "{}", o.all());
    assert!(api.journal().is_empty(), "{:?}", api.journal());
    // An approval the agent resolved does not count.
    ws.decide(&["--write-plan", &hash], "agent");
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout
            .contains("it was resolved by agent, not by the user"),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty(), "{:?}", api.journal());
    // A changed plan is a new hash: the old approval does not carry over.
    ws.decide(&["--write-plan", &hash], "user");
    let doc = ws.path().join("tests/live/rename_issue.graphql");
    let t = std::fs::read_to_string(&doc).unwrap();
    std::fs::write(&doc, t.replace("Renamed", "Renamed again")).unwrap();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.stdout.contains("write-plan-unapproved "), "{}", o.all());
    assert!(!o.stdout.contains(&hash), "{}", o.all());
    assert!(api.journal().is_empty(), "{:?}", api.journal());
}

#[test]
fn an_id_from_a_list_or_a_literal_is_refused_and_nothing_is_sent() {
    let api = Api::start();
    // The cleanup takes its id from a list read.
    let from_list = LIFECYCLE_YAML.replace(
        "  - name: delete_issue\n    safety: write\n    variables:\n      index: {from: create_issue, path: .data.gitea_createIssue.number}\n",
        "  - name: list_issues\n  - name: delete_issue\n    safety: write\n    variables:\n      index:\n        from: list_issues\n        path: .data.gitea_listIssues[0].number\n",
    );
    let ws = Ws::new(&from_list);
    ws.declare_target(&api, "identity:fixture");
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains("live: writes refused: write-contract-invalid: live-lifecycle-id-unchained: delete_issue (cleanup of issue) reads index from list_issues, which is not issue's create create_issue: a lifecycle touches only what its create made\n"),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty(), "{:?}", api.journal());
    // lint reports the same rule as an error.
    let (_, lint, _) = ws.binary(&["lint", &ws.path().to_string_lossy(), "--json"]);
    assert!(
        lint.contains("\"rule\": \"live-lifecycle-id-unchained\""),
        "{}",
        lint
    );

    // A literal id.
    let ws = Ws::new(LIFECYCLE_YAML);
    std::fs::write(
        ws.path().join("tests/live/rename_issue.graphql"),
        "mutation { gitea_editIssue(owner: \"sf-scratch\", repo: \"scratch\", index: 1, title: \"x\") { number } }\n",
    )
    .unwrap();
    let yaml = LIFECYCLE_YAML.replace(
        "  - name: rename_issue\n    safety: write\n    variables:\n      index: {from: create_issue, path: .data.gitea_createIssue.number}\n",
        "  - name: rename_issue\n    safety: write\n",
    );
    std::fs::write(ws.path().join("tests/live.yaml"), yaml).unwrap();
    let violations = ws.plan()["violations"].clone();
    assert!(
        violations.to_string().contains("rename_issue (step of issue) passes index as the literal \\\"1\\\", not from create_issue"),
        "{}",
        violations
    );
}

#[test]
fn every_contract_rule_is_reported() {
    let ws = Ws::new(LIFECYCLE_YAML);
    let rules = |yaml: &str| -> Vec<String> {
        std::fs::write(ws.path().join("tests/live.yaml"), yaml).unwrap();
        ws.plan()["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                format!(
                    "{}: {}",
                    v["rule"].as_str().unwrap(),
                    v["message"].as_str().unwrap()
                )
            })
            .collect()
    };
    assert_eq!(rules(LIFECYCLE_YAML), Vec::<String>::new());
    let has = |got: &[String], want: &str| {
        assert!(
            got.iter().any(|g| g.starts_with(want)),
            "{} not in {:#?}",
            want,
            got
        );
    };
    // scratch without scope
    let r = rules(
        &LIFECYCLE_YAML.replace("  scope:\n    - {argument: owner, value: sf-scratch}\n", ""),
    );
    has(&r, "live-writes-scope-missing: writes.target is scratch");
    // a create that does not send the scope literal
    let r = rules(&LIFECYCLE_YAML.replace("value: sf-scratch", "value: elsewhere"));
    has(&r, "live-lifecycle-scope-mismatch: create_issue sends owner as \"sf-scratch\"; writes.scope pins it to the literal \"elsewhere\"");
    // an unknown case
    let r = rules(&LIFECYCLE_YAML.replace(
        "steps: [rename_issue]",
        "steps: [rename_issue, no_such_case]",
    ));
    has(
        &r,
        "live-lifecycle-unknown-case: lifecycle issue names no_such_case",
    );
    // cleanup and residue both, or neither
    let r = rules(&LIFECYCLE_YAML.replace(
        "    cleanup: delete_issue\n",
        "    cleanup: delete_issue\n    residue: stays\n",
    ));
    has(
        &r,
        "live-lifecycle-teardown: lifecycle issue names 2 of cleanup:",
    );
    let r = rules(&LIFECYCLE_YAML.replace("    cleanup: delete_issue\n", ""));
    has(
        &r,
        "live-lifecycle-teardown: lifecycle issue names none of cleanup:",
    );
    has(&r, "live-write-no-lifecycle: delete_issue is a write");
    // a case in two lifecycles
    let r = rules(&format!(
        "{}  - name: again\n    create: rename_issue\n    id: .x\n    cleanup: delete_issue\n",
        LIFECYCLE_YAML.replace("exclusions: []\n", "")
    ));
    has(
        &r,
        "live-lifecycle-overlap: delete_issue is in lifecycles issue and again",
    );
    // a write in no lifecycle
    let r = rules(&LIFECYCLE_YAML.replace("steps: [rename_issue]", "steps: []"));
    has(&r, "live-write-no-lifecycle: rename_issue is a write");
    // max_writes
    let r = rules(&LIFECYCLE_YAML.replace("  scope:", "  max_writes: 2\n  scope:"));
    has(&r, "live-writes-over-limit: 3 write case(s) are in lifecycles or have a declared side effect, more than writes.max_writes (2)");
    // a step listed before its create
    let moved = LIFECYCLE_YAML
        .replace("  - name: create_issue\n    safety: write\n    require: .data.gitea_createIssue.title == \"Live write\"\n", "")
        .replace("  - name: delete_issue\n", "  - name: create_issue\n    safety: write\n  - name: delete_issue\n");
    let r = rules(&moved);
    has(&r, "live-lifecycle-order: rename_issue (step of issue) is listed before its create create_issue");
    // a write case that sends two requests
    std::fs::write(
        ws.path().join("tests/live/rename_issue.graphql"),
        "mutation($index: ID!) { a: gitea_editIssue(owner: \"sf-scratch\", repo: \"scratch\", index: $index, title: \"x\") { number } b: gitea_editIssue(owner: \"sf-scratch\", repo: \"scratch\", index: $index, title: \"y\") { number } }\n",
    )
    .unwrap();
    let r = rules(LIFECYCLE_YAML);
    has(
        &r,
        "live-write-shape: rename_issue sends 1 operation(s) with 2 root field(s)",
    );
    std::fs::write(
        ws.path().join("tests/live/rename_issue.graphql"),
        "mutation($index: ID!) { gitea_editIssue(owner: \"sf-scratch\", repo: \"scratch\", index: $index, title: \"Renamed\") { number title } }\n",
    )
    .unwrap();
    // the identity is not a read
    let r = rules(&LIFECYCLE_YAML.replace(
        "identity: {from: current_user",
        "identity: {from: create_issue",
    ));
    has(
        &r,
        "live-writes-identity: writes.identity.from names create_issue, which is not a read case",
    );
}

#[test]
fn a_bulk_path_or_an_array_body_is_unclassified() {
    let ws = Ws::new(LIFECYCLE_YAML);
    let sdl_path = ws.path().join("gitea.graphql");
    let sdl = std::fs::read_to_string(&sdl_path).unwrap();
    std::fs::write(
        &sdl_path,
        sdl.replace(
            "DELETE: \"/repos/{$args.owner}/{$args.repo}/issues/{$args.index}\"",
            "DELETE: \"/repos/{$args.owner}/{$args.repo}/issues/bulk/{$args.index}\"",
        )
        .replace(
            "        title: $args.title\n        \"\"\"",
            "        $([$args.title])\n        \"\"\"",
        ),
    )
    .unwrap();
    let v = ws.plan()["violations"].to_string();
    assert!(v.contains("live-write-unclassified"), "{}", v);
    assert!(v.contains("has a bulk or batch segment"), "{}", v);
    assert!(
        v.contains("its connector's body is a top-level array"),
        "{}",
        v
    );
    // An effects: entry is the classification such a write waits for.
    std::fs::write(
        ws.path().join("tests/live.yaml"),
        format!(
            "{}{}{}",
            LIFECYCLE_YAML,
            effects(EDIT_OP, "external", "renames many issues at once"),
            effects(DELETE_OP, "irreversible", "deletes many issues at once")
                .trim_start_matches("effects:\n")
        ),
    )
    .unwrap();
    let v = ws.plan()["violations"].to_string();
    assert!(!v.contains("live-write-unclassified"), "{}", v);
}

// ── the plan and its hash ────────────────────────────────────────────────────

#[test]
fn dry_run_prints_the_plan_and_sends_nothing() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(&api, "identity:fixture");
    let hash = ws.plan()["hash"].as_str().unwrap().to_string();
    let o = ws.run(&api, &["--writes", "--dry-run"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    let s = &o.stdout;
    let at = |needle: &str| {
        s.find(needle)
            .unwrap_or_else(|| panic!("{} not in\n{}", needle, s))
    };
    assert!(
        s.starts_with(&format!(
            "live: writes: plan for target scratch {} (identity fixture), decision D-",
            api.host()
        )),
        "{}",
        s
    );
    // Run order: the create, the step, then the cleanup.
    assert!(
        at("WRITE 1: create_issue — lifecycle issue, create")
            < at("WRITE 2: rename_issue — lifecycle issue, step")
    );
    assert!(at("WRITE 2: rename_issue") < at("WRITE 3: delete_issue — lifecycle issue, cleanup"));
    assert!(
        s.contains(
            "  request: POST /repos/{$args.owner}/{$args.repo}/issues  (gitea_createIssue)\n"
        ),
        "{}",
        s
    );
    assert!(s.contains("  request: PATCH /repos/{$args.owner}/{$args.repo}/issues/{$args.index}  (gitea_editIssue)\n"), "{}", s);
    assert!(
        s.contains("  variable $index = create_issue .data.gitea_createIssue.number\n"),
        "{}",
        s
    );
    assert!(
        s.contains("  body mapping:\n    title: $args.title\n"),
        "{}",
        s
    );
    assert!(s.contains("  body mapping: none\n"), "{}", s);
    assert!(s.contains(&format!("plan hash: {}\n", hash)), "{}", s);
    // Nothing at all reached the API: not even the preflight.
    assert!(api.journal().is_empty(), "{:?}", api.journal());
}

#[test]
fn the_hash_ignores_yaml_layout_and_comments_and_follows_what_is_sent() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(&api, "identity:fixture");
    let h = || ws.plan()["hash"].as_str().unwrap().to_string();
    let base = h();
    assert_eq!(base.len(), 64);
    assert_eq!(h(), base, "deterministic");
    // Key order, flow vs block style, comments: the same plan.
    let relaid = LIFECYCLE_YAML
        .replace(
            "  identity: {from: current_user, path: .data.gitea_currentUser.login}\n",
            "  # who the credential is\n  identity:\n    path: .data.gitea_currentUser.login\n    from: current_user\n",
        )
        .replace("    steps: [rename_issue]\n", "    steps:\n      - rename_issue\n");
    std::fs::write(ws.path().join("tests/live.yaml"), &relaid).unwrap();
    let doc = ws.path().join("tests/live/create_issue.graphql");
    let original = std::fs::read_to_string(&doc).unwrap();
    std::fs::write(
        &doc,
        format!("# a comment\n{}", original.replace(", ", ",\n  ")),
    )
    .unwrap();
    assert_eq!(h(), base, "layout moved the hash");
    // What is sent moves it: a literal, the scope, the target.
    std::fs::write(&doc, original.replace("Live write", "Other title")).unwrap();
    let changed = h();
    assert_ne!(changed, base);
    std::fs::write(&doc, &original).unwrap();
    assert_eq!(h(), base);
    std::fs::write(
        ws.path().join("tests/live.yaml"),
        relaid
            .replace("max_writes", "x")
            .replace("  scope:", "  max_writes: 5\n  scope:"),
    )
    .unwrap();
    assert_ne!(h(), base);
}

// ── the ledger stays on this machine ─────────────────────────────────────────

#[test]
fn a_ledger_git_would_commit_is_refused() {
    let api = Api::start();
    let ws = ready(&api);
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .current_dir(ws.path())
            .env("HOME", ws.scratch.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {:?}: {:?}", args, o);
    };
    git(&["init", "-q"]);
    // The pilot ships a .gitignore for the ledger; this test starts without.
    std::fs::remove_file(ws.path().join(".gitignore")).unwrap();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: writes refused: write-ledger-tracked — git does not ignore"),
        "{}",
        o.all()
    );
    std::fs::write(ws.path().join(".factory/live-ledger.jsonl"), "").unwrap();
    git(&["add", "-f", ".factory/live-ledger.jsonl"]);
    std::fs::write(ws.path().join(".gitignore"), ".factory/live-ledger.jsonl\n").unwrap();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: writes refused: write-ledger-tracked — git tracks"),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty(), "{:?}", api.journal());
    // Ignored and untracked: the run goes ahead.
    git(&["rm", "-q", "--cached", ".factory/live-ledger.jsonl"]);
    std::fs::remove_file(ws.path().join(".factory/live-ledger.jsonl")).unwrap();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
}

// ── --record with --writes ───────────────────────────────────────────────────

#[test]
fn record_with_writes_keeps_the_write_bodies_as_samples() {
    let api = Api::start();
    let ws = ready(&api);
    let journal = serde_json::json!({
        "requests": [{
            "request": {
                "url": "/repos/sf-scratch/scratch/issues",
                "method": "POST",
                "headers": {"Host": "127.0.0.1:8080", "Authorization": format!("token {}", TOKEN), "Content-Type": "application/json"},
                "body": "{\"title\":\"Live write\"}",
                "loggedDateString": "2026-11-17T10:00:00.000Z"
            },
            "responseDefinition": {"status": 201, "proxyBaseUrl": api.base()},
            "response": {"status": 201, "headers": {"Content-Type": "application/json"}, "body": "{\"number\":7,\"title\":\"Live write\"}"},
            "wasMatched": true
        }],
        "meta": {"total": 1}
    });
    api.behaviour.lock().unwrap().create_journal = journal.to_string();
    let o = ws.run(&api, &["--writes", "--record"]);
    assert!(
        o.stdout
            .contains("samples import: case create_issue: 1 exchange(s): 1 saved"),
        "{}",
        o.all()
    );
    let dir = ws
        .path()
        .join(".factory/samples/post_repos_owner_repo_issues");
    let sample: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("1.json"))
            .unwrap_or_else(|e| panic!("{}: {}\n{}", dir.display(), e, o.all())),
    )
    .unwrap();
    assert_eq!(sample["request"]["method"], "POST");
    assert_eq!(
        sample["request"]["body"],
        serde_json::json!({"title": "Live write"})
    );
    assert_eq!(sample["case"], "create_issue");
    let all = std::fs::read_to_string(dir.join("1.json")).unwrap();
    assert!(!all.contains(TOKEN));
    // The writes ran and were torn down.
    assert_eq!(api.writes(), vec![post_issue(), patch(7), delete(7)]);
}

// ── flags ────────────────────────────────────────────────────────────────────

#[test]
fn flag_combinations_are_defined() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    for (args, needle) in [
        (
            &["--writes", "--check"][..],
            "--writes runs the credential check itself",
        ),
        (
            &["--writes", "--json"][..],
            "--json belongs to --check; --writes prints lines only",
        ),
        (
            &["--draft", "--writes"][..],
            "--draft --writes (drafting lifecycles) is not built",
        ),
        (&["--draft", "--writes", "--dry-run"][..], "is not built"),
        (
            &["--writes", "--dry-run", "--record"][..],
            "there is nothing to --record",
        ),
        (
            &["--cleanup", "--writes"][..],
            "--cleanup replays the ledger",
        ),
        (
            &["--cleanup", "--record"][..],
            "--cleanup replays the ledger",
        ),
        (
            &["--cleanup", "--dry-run"][..],
            "--cleanup replays the ledger",
        ),
        (&["--dry-run"][..], "--dry-run belongs to --draft"),
        (
            &["--side-effects"][..],
            "--side-effects belongs to --writes",
        ),
        (
            &["--record", "--side-effects"][..],
            "--side-effects belongs to --writes",
        ),
        (
            &["--cleanup", "--side-effects", "--record"][..],
            "the only flag it takes is --side-effects",
        ),
        (&["--writes", "--nope"][..], "live: unknown flag --nope"),
    ] {
        let o = ws.run(&api, args);
        assert_eq!(o.code, Some(2), "{:?}: {}", args, o.all());
        assert!(o.stderr.contains(needle), "{:?}: {}", args, o.all());
    }
    assert!(api.journal().is_empty());
}

// ── evidence ─────────────────────────────────────────────────────────────────

/// evidence reads the lines live.sh prints: the target, each write's outcome
/// and its `not_run` reason, and what was left behind (a fail for every
/// operation its lifecycle exercised, never a pass).
#[test]
fn evidence_records_writes_not_run_left_behind_and_the_target() {
    let api = Api::start();
    let ws = ready(&api);
    let scripts = tempfile::tempdir().unwrap();
    for f in ["compose.sh", "unit.sh", "e2e.sh"] {
        executable(&scripts.path().join(f), "exit 3");
    }
    let out_file = ws.scratch.path().join("live.out");
    executable(
        &scripts.path().join("live.sh"),
        &format!(
            "cat {}; exit \"$(cat {}.code)\"",
            out_file.display(),
            out_file.display()
        ),
    );
    let evidence = |stdout: &str, code: i32| -> serde_json::Value {
        std::fs::write(&out_file, stdout).unwrap();
        std::fs::write(format!("{}.code", out_file.display()), code.to_string()).unwrap();
        let o = Command::new(bare())
            .args(["evidence"])
            .arg(ws.path())
            .args(["--scripts"])
            .arg(scripts.path())
            .args(["--only", "live"])
            .output()
            .unwrap();
        assert!(o.status.code().is_some(), "{:?}", o);
        let text =
            std::fs::read_to_string(ws.path().join(".factory/evidence/latest.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    // A plain run: the writes are not_run, with the reason.
    let plain = ws.run(&api, &[]);
    let e = evidence(&plain.stdout, plain.code.unwrap());
    let ops = &e["operations"];
    assert_eq!(
        ops["post:/repos/{owner}/{repo}/issues"]["live"], "not_run",
        "{}",
        ops
    );
    assert_eq!(
        ops["post:/repos/{owner}/{repo}/issues"]["note"],
        "live not run: writes are not enabled for this run"
    );
    assert_eq!(ops["get:/user"]["live"], "pass");
    let writes = e["layers"]["live"]["writes"].as_array().unwrap();
    assert!(
        writes
            .iter()
            .any(|w| w["case"] == "create_issue" && w["status"] == "not_run"),
        "{:?}",
        writes
    );
    // A run that left the issue behind: the target, the finding, and no
    // operation of the lifecycle is a pass.
    api.behaviour.lock().unwrap().fail_delete = true;
    let left = ws.run(&api, &["--writes"]);
    assert_eq!(left.code, Some(1), "{}", left.all());
    let e = evidence(&left.stdout, 1);
    let live = &e["layers"]["live"];
    assert_eq!(live["status"], "fail");
    assert_eq!(live["write_target"]["kind"], "scratch");
    assert_eq!(live["write_target"]["host"], api.host());
    assert_eq!(live["write_target"]["identity"], "fixture");
    assert_eq!(live["left_behind"][0]["lifecycle"], "issue");
    assert_eq!(live["left_behind"][0]["id"], "7");
    let ops = &e["operations"];
    for key in [
        "post:/repos/{owner}/{repo}/issues",
        "patch:/repos/{owner}/{repo}/issues/{index}",
        "delete:/repos/{owner}/{repo}/issues/{index}",
    ] {
        assert_eq!(ops[key]["live"], "fail", "{}: {}", key, ops);
    }
    // The evidence file still meets its contract.
    let (_, lint, _) = ws.binary(&["lint", &ws.path().to_string_lossy(), "--json"]);
    let lint: serde_json::Value = serde_json::from_str(&lint).unwrap();
    let contract: Vec<&serde_json::Value> = lint["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["rule"] == "contract" && f["file"] == ".factory/evidence/latest.json")
        .collect();
    assert!(contract.is_empty(), "{:?}", contract);
}

// ── the decision fields ──────────────────────────────────────────────────────

#[test]
fn decisions_add_validates_and_lists_the_write_fields() {
    let ws = Ws::new(LIFECYCLE_YAML);
    let dir = ws.path().to_string_lossy().to_string();
    let add = |extra: &[&str]| {
        let mut args = vec!["decisions", "add", &dir, "--title", "T"];
        args.extend_from_slice(extra);
        Command::new(bare()).args(&args).output().unwrap()
    };
    for (bad, msg) in [
        ("prod|h|host-only", "kind must be sandbox or scratch"),
        ("scratch|https://h/api|host-only", "host is host[:port]"),
        ("scratch|h|someone", "the third part is identity:VALUE"),
        ("scratch|h", "expects kind|host|identity:VALUE"),
    ] {
        let o = add(&["--write-target", bad]);
        assert_eq!(o.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&o.stderr).contains(msg),
            "{}: {:?}",
            bad,
            o
        );
    }
    let o = add(&["--write-plan", "ABC"]);
    assert_eq!(o.status.code(), Some(1));
    // An open record is kept, and the note says it does not count yet.
    let o = add(&["--write-target", "sandbox|API.example.com|host-only"]);
    assert!(o.status.success(), "{:?}", o);
    assert!(String::from_utf8_lossy(&o.stderr)
        .contains("counts only once the user resolves the record"));
    let list = Command::new(bare())
        .args(["decisions", "list", &dir, "--json"])
        .output()
        .unwrap();
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let rec = list["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d.get("write_target").is_some())
        .unwrap();
    assert_eq!(
        rec["write_target"],
        serde_json::json!({"kind": "sandbox", "host": "api.example.com", "host_only": true})
    );
    let text = Command::new(bare())
        .args(["decisions", "list", &dir])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&text.stdout)
        .contains("write target: sandbox api.example.com (host only)"));
}

/// With no identity case the binding is the host alone, and the decision
/// must say so; a decision that names an identity tests/live.yaml cannot
/// read is a mismatch, refused before anything is sent.
#[test]
fn a_host_only_binding_needs_a_host_only_decision() {
    let api = Api::start();
    let yaml = LIFECYCLE_YAML.replace(
        "  identity: {from: current_user, path: .data.gitea_currentUser.login}\n",
        "",
    );
    let ws = Ws::new(&yaml);
    ws.declare_target(&api, "identity:fixture");
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains("live: writes refused: write-target-mismatch — decision D-")
            && o.stdout.contains("names the identity fixture, but tests/live.yaml declares no identity case to read it; nothing was sent\n"),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty(), "{:?}", api.journal());
    let ws = Ws::new(&yaml);
    ws.declare_target(&api, "host-only");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "live: writes: target scratch {} (host only), decision D-",
            api.host()
        )),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue(), patch(7), delete(7)]);
}

// ── fix round: consent, replay, base URL, failed creates, chains ─────────────

impl Ws {
    fn edit(&self, rel: &str, from: &str, to: &str) {
        let f = self.path().join(rel);
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(t.contains(from), "{} has no {:?}", rel, from);
        std::fs::write(&f, t.replacen(from, to, 1)).unwrap();
    }
    fn yaml(&self, text: &str) {
        std::fs::write(self.path().join("tests/live.yaml"), text).unwrap();
    }
    fn doc(&self, name: &str, text: &str) {
        std::fs::write(
            self.path().join(format!("tests/live/{}.graphql", name)),
            format!("{}\n", text),
        )
        .unwrap();
    }
    fn rules(&self) -> String {
        self.plan()["violations"].to_string()
    }
    /// The id of the user-approved plan decision.
    fn approved_plan_decision(&self) -> String {
        let o = Command::new(bare())
            .args(["decisions", "list"])
            .arg(self.path())
            .arg("--json")
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|d| {
                d.get("write_plan_hash").is_some()
                    && d["resolution"]["chosen"] == serde_json::json!(["approve"])
            })
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

/// A rejected or reopened record never counts, for the target or the plan,
/// and the refusal says why; `add` sets the two choices itself.
#[test]
fn a_rejected_or_reopened_consent_never_counts() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    *ws.base.borrow_mut() = api.base();
    let spec = format!("scratch|{}|identity:fixture", api.host());
    ws.decide_as(&["--write-target", &spec], "user", "reject");
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.stdout.contains("write-target-undeclared"), "{}", o.all());
    assert!(
        o.stdout.contains("does not count: the user chose reject"),
        "{}",
        o.all()
    );
    // The plan: a reject does not approve it.
    ws.decide(&["--write-target", &spec], "user");
    let hash = ws.plan()["hash"].as_str().unwrap().to_string();
    ws.decide_as(&["--write-plan", &hash], "user", "reject");
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout
            .contains(&format!("write-plan-unapproved {}", hash)),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("the user chose reject"), "{}", o.all());
    assert!(
        o.stdout.contains("--chosen approve --by user"),
        "{}",
        o.all()
    );
    // Approved, then reopened: open again, so it does not count.
    ws.decide(&["--write-plan", &hash], "user");
    let id = ws.approved_plan_decision();
    let r = Command::new(bare())
        .args(["decisions", "reopen"])
        .arg(ws.path())
        .args(["--id", &id])
        .output()
        .unwrap();
    assert!(r.status.success(), "{:?}", r);
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout
            .contains(&format!("{} does not count: it is open", id)),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty(), "{:?}", api.journal());
    // `add` refuses its own choices next to a consent field.
    let o = Command::new(bare())
        .args(["decisions", "add"])
        .arg(ws.path())
        .args([
            "--title",
            "T",
            "--choice",
            "yes",
            "--choice",
            "no",
            "--write-plan",
            &hash,
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("exactly the choices approve and reject"));
}

/// --cleanup replays only the planned cleanup of the current, approved plan:
/// a document in the entry is never sent; a forged case, an extra variable
/// or a changed plan keeps the entry and sends nothing.
#[test]
fn cleanup_replays_only_the_planned_cleanup_of_the_approved_plan() {
    let api = Api::start();
    let ws = ready(&api);
    api.behaviour.lock().unwrap().fail_delete = true;
    ws.run(&api, &["--writes"]);
    api.behaviour.lock().unwrap().fail_delete = false;
    let ledger = ws.path().join(".factory/live-ledger.jsonl");
    let original: serde_json::Value =
        serde_json::from_str(std::fs::read_to_string(&ledger).unwrap().trim()).unwrap();
    let put = |e: &serde_json::Value| std::fs::write(&ledger, format!("{}\n", e)).unwrap();
    let kept = |o: &Out, why: &str| {
        assert_eq!(o.code, Some(1), "{}", o.all());
        assert!(
            o.stdout
                .contains(&format!("LEFT BEHIND: issue 7 — kept: {}", why)),
            "{}",
            o.all()
        );
    };
    // A forged case name.
    let mut e = original.clone();
    e["cleanup"]["case"] = "create_issue".into();
    put(&e);
    let before = api.writes();
    let o = ws.run(&api, &["--cleanup"]);
    kept(
        &o,
        "it names the cleanup create_issue, and the plan's cleanup of issue is delete_issue",
    );
    assert_eq!(api.writes(), before);
    // An extra variable.
    let mut e = original.clone();
    e["cleanup"]["variables"]["owner"] = "victim".into();
    put(&e);
    let o = ws.run(&api, &["--cleanup"]);
    kept(
        &o,
        "it gives delete_issue variable(s) the plan does not chain from the create: owner",
    );
    assert_eq!(api.writes(), before);
    // A changed plan.
    put(&original);
    ws.edit(
        "tests/live/rename_issue.graphql",
        "Renamed",
        "Renamed again",
    );
    let o = ws.run(&api, &["--cleanup"]);
    kept(&o, "it was written under plan ");
    assert_eq!(api.writes(), before);
    ws.edit(
        "tests/live/rename_issue.graphql",
        "Renamed again",
        "Renamed",
    );
    // A forged document: ignored; the planned delete is what is sent.
    let mut e = original.clone();
    e["cleanup"]["document"] =
        r#"mutation { gitea_createIssue(owner: "victim", repo: "r", title: "x") { number } }"#
            .into();
    put(&e);
    let o = ws.run(&api, &["--cleanup"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    let mut want = before.clone();
    want.push(delete(7));
    assert_eq!(api.writes(), want);
    assert!(ws.ledger().is_empty());
}

/// The base URL set only in the credentials file is the one the checks
/// validate and the one the router (and WireMock) sends to.
#[test]
fn a_base_url_only_in_the_credentials_file_is_the_host_checked_and_sent_to() {
    let api = Api::start();
    let ws = ready(&api);
    let env_file = ws.scratch.path().join("live.env");
    std::fs::write(&env_file, format!("GITEA_BASE_URL={}\n", api.base())).unwrap();
    let with_file = |c: &mut Command| {
        c.env_remove("GITEA_BASE_URL")
            .env("GRAPHOS_FACTORY_CORE_LIVE_ENV", &env_file);
    };
    let o = ws.run_with(&api, &["--writes"], with_file);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains(&format!("live: writes: target scratch {} ", api.host())),
        "{}",
        o.all()
    );
    let rendered = std::fs::read_to_string(ws.scratch.path().join("rendered.graphql")).unwrap();
    assert!(
        rendered.contains(&format!(r#"baseURL: "{}""#, api.base())),
        "the router was given another host: {}",
        rendered
            .lines()
            .find(|l| l.contains("baseURL"))
            .unwrap_or("")
    );
    // --record: WireMock proxies to that host.
    let _ = ws.run_with(&api, &["--writes", "--record"], with_file);
    let mapping: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(ws.scratch.path().join("mapping.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(mapping["response"]["proxyBaseUrl"], api.base());
}

/// A create that was sent and failed its verdict may still have created:
/// an id in its answer is recorded and torn down; with no id the run says
/// so, never a silent zero.
#[test]
fn a_create_that_failed_after_it_was_sent_is_torn_down_or_named() {
    let api = Api::start();
    let ws = Ws::new(&LIFECYCLE_YAML.replace(
        r#"require: .data.gitea_createIssue.title == "Live write""#,
        r#"require: .data.gitea_createIssue.title == "Another title""#,
    ));
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("FAIL: create_issue (write) — require did not evaluate to true"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("live: writes: created issue 7 "),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("PASS: delete_issue (write) — cleanup of issue 7\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue(), delete(7)]);
    assert!(ws.ledger().is_empty());
    // No id at all: named, counted, and the run fails.
    let api = Api::start();
    let ws = ready(&api);
    api.behaviour.lock().unwrap().fail_create = true;
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains("POSSIBLY LEFT BEHIND: issue — the create was sent and its answer gives no usable id at .data.gitea_createIssue.number; check the target\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains(", 1 possibly left behind\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue()]);
}

/// Every path parameter of a step or cleanup is tied to the create: chained
/// from it, or the very literal it passes; a scope argument is never a
/// variable, nor a variable's default.
#[test]
fn every_path_parameter_and_scope_argument_is_tied_to_the_create() {
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.edit(
        "tests/live/rename_issue.graphql",
        r#"repo: "scratch""#,
        r#"repo: "victim-repo""#,
    );
    let v = ws.rules();
    assert!(
        v.contains(r#"rename_issue (step of issue) passes repo as the literal \"victim-repo\", but create_issue passes \"scratch\": it would address another parent"#),
        "{}",
        v
    );
    ws.edit(
        "tests/live/rename_issue.graphql",
        r#"repo: "victim-repo""#,
        r#"repo: "scratch""#,
    );
    assert_eq!(ws.rules(), "[]");
    // The scope argument through a variable with a default.
    ws.doc(
        "rename_issue",
        r#"mutation($index: ID!, $o: String = "sf-scratch") { gitea_editIssue(owner: $o, repo: "scratch", index: $index, title: "Renamed") { number title } }"#,
    );
    let v = ws.rules();
    assert!(
        v.contains("rename_issue sends owner as $o; writes.scope pins it to the literal"),
        "{}",
        v
    );
}

/// The create creates: never a PATCH or DELETE, never a path that ends in
/// a parameter.
#[test]
fn the_create_must_create() {
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.doc(
        "create_issue",
        r#"mutation { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: 1, title: "Live write") { number title } }"#,
    );
    let v = ws.rules();
    assert!(
        v.contains("live-lifecycle-role") && v.contains("lifecycle issue's create create_issue (gitea_editIssue) sends PATCH, which changes or removes a record and creates none"),
        "{}",
        v
    );
}

/// A jq program tests/live.yaml writes cannot read the environment, and a
/// value carrying the credential is refused before it is shown or sent.
#[test]
fn jq_programs_from_live_yaml_never_read_the_credential() {
    // The id.
    let api = Api::start();
    let ws = Ws::new(&LIFECYCLE_YAML.replace(".data.gitea_createIssue.number", "env.GITEA_TOKEN"));
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert!(
        o.stdout.contains("POSSIBLY LEFT BEHIND: issue — "),
        "{}",
        o.all()
    );
    assert!(!api.journal().iter().any(|u| u.path.contains(TOKEN)));
    assert!(!ws.path().join(".factory/live-ledger.jsonl").exists());
    // The identity path.
    let api = Api::start();
    let ws = Ws::new(&LIFECYCLE_YAML.replace(".data.gitea_currentUser.login", "env.GITEA_TOKEN"));
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains(
            "write-target-mismatch — the identity case current_user read no usable value"
        ),
        "{}",
        o.all()
    );
    assert!(api.writes().is_empty());
    // An identity the API answers with the credential itself.
    let api = Api::start();
    api.behaviour.lock().unwrap().login = TOKEN.to_string();
    let ws = ready(&api);
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("read a value that carries the credential"),
        "{}",
        o.all()
    );
    assert!(api.writes().is_empty());
    // A chain path and a require, in a plain run.
    let api = Api::start();
    let ws = Ws::new(
        "cases:\n  - name: version\n    require: (env.GITEA_TOKEN | length) > 0\n  - name: current_user\n  - name: list_issues\n    variables:\n      x: {from: current_user, path: env.GITEA_TOKEN}\n",
    );
    ws.doc("list_issues", r#"query($x: String) { gitea_listIssues(owner: "sf-scratch", repo: "scratch", state: open, type: issues) { number } }"#);
    let o = ws.run(&api, &[]);
    assert!(
        o.stdout
            .contains("FAIL: version (read) — require did not evaluate to true (false)"),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("FAIL: list_issues (read) — variable $x resolved to null from current_user (env.GITEA_TOKEN)"), "{}", o.all());
}

/// An unreadable ledger is never an empty one, and a second run cannot
/// start while one holds the lock.
#[test]
fn an_unreadable_or_locked_ledger_refuses_the_run() {
    let api = Api::start();
    let ws = ready(&api);
    let ledger = ws.path().join(".factory/live-ledger.jsonl");
    std::fs::write(&ledger, "not json\n").unwrap();
    for args in [&["--writes"][..], &["--cleanup"][..]] {
        let o = ws.run(&api, args);
        assert_eq!(o.code, Some(1), "{:?}: {}", args, o.all());
        assert!(o.stdout.contains("live: writes refused: write-ledger-unreadable — .factory/live-ledger.jsonl cannot be read (above); it is left as it is and nothing was sent"), "{}", o.all());
        assert_eq!(std::fs::read_to_string(&ledger).unwrap(), "not json\n");
    }
    std::fs::remove_file(&ledger).unwrap();
    std::fs::create_dir(ws.path().join(".factory/live-ledger.jsonl.lock")).unwrap();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.stdout.contains("write-ledger-locked"), "{}", o.all());
    assert!(
        ws.path().join(".factory/live-ledger.jsonl.lock").exists(),
        "another run's lock was removed"
    );
    assert!(api.journal().is_empty());
}

/// The hash follows each write's whole @connect and the base URL; an
/// absolute URL or a connector below a write's root is refused; a workspace
/// that changes after the copy is refused.
#[test]
fn the_hash_covers_the_connector_and_base_url_and_the_copy_is_what_is_sent() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(&api, "identity:fixture");
    let h = || ws.plan()["hash"].as_str().unwrap().to_string();
    let base = h();
    ws.edit(
        "gitea.graphql",
        r#"selection: "$(true)""#,
        r#"selection: "$(false)""#,
    );
    assert_ne!(h(), base, "the delete's @connect moved nothing");
    ws.edit(
        "gitea.graphql",
        r#"selection: "$(false)""#,
        r#"selection: "$(true)""#,
    );
    assert_eq!(h(), base);
    *ws.base.borrow_mut() = format!("{}/v2", api.base());
    assert_ne!(h(), base, "the base URL moved nothing");
    *ws.base.borrow_mut() = api.base();
    // An absolute URL.
    ws.edit(
        "gitea.graphql",
        r#"DELETE: "/repos/{$args.owner}/{$args.repo}/issues/{$args.index}""#,
        r#"DELETE: "https://elsewhere.example/repos/{$args.owner}/{$args.repo}/issues/{$args.index}""#,
    );
    assert!(
        ws.rules().contains("live-write-absolute-url"),
        "{}",
        ws.rules()
    );
    ws.edit(
        "gitea.graphql",
        r#"DELETE: "https://elsewhere.example/repos/{$args.owner}"#,
        r#"DELETE: "/repos/{$args.owner}"#,
    );
    // A connector below a write's root.
    ws.edit(
        "tests/live/rename_issue.graphql",
        "{ number title }",
        "{ number repository { ownerUser { id } } }",
    );
    let v = ws.rules();
    assert!(v.contains(r#""rule":"live-write-nested-connect""#) && v.contains("rename_issue selects Gitea_RepositoryMeta.ownerUser, which has a connector of its own"), "{}", v);
    ws.edit(
        "tests/live/rename_issue.graphql",
        "{ number repository { ownerUser { id } } }",
        "{ number title }",
    );
    // The copy: a change after it is refused.
    let snap = tempfile::tempdir().unwrap();
    let run = |verb: &str| {
        Command::new(bare())
            .args(["live-writes", verb])
            .arg(ws.path())
            .args(if verb == "snapshot" {
                ["--out"]
            } else {
                ["--snapshot"]
            })
            .arg(snap.path())
            .output()
            .unwrap()
    };
    assert!(run("snapshot").status.success());
    assert!(run("snapshot-check").status.success());
    ws.edit("tests/live/delete_issue.graphql", "scratch", "scratch2");
    let o = run("snapshot-check");
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stdout)
        .contains("write-plan-changed — tests/live/delete_issue.graphql changed"));
}

/// A query reaching a field whose own connector is not a GET is a write,
/// through fragments and aliases too.
#[test]
fn a_query_that_reaches_a_write_connector_below_its_root_is_a_write() {
    let api = Api::start();
    let ws = Ws::new("cases:\n  - name: poke\n  - name: poke_fragment\n  - name: version\n");
    ws.edit(
        "gitea.graphql",
        "type Gitea_Issue {",
        "type Gitea_Issue {\n  poke: Boolean\n    @connect(source: \"gitea\", http: { POST: \"/repos/x/issues/{$this.number}/poke\" }, selection: \"$(true)\")",
    );
    ws.doc("poke", r#"query { gitea_issue(owner: "fixture", repo: "fixture-repo", index: 1) { number poke } }"#);
    ws.doc("poke_fragment", r#"query { ...F } fragment F on Query { a: gitea_issue(owner: "fixture", repo: "fixture-repo", index: 1) { n: number p: poke } }"#);
    let (_, out, err) = ws.binary(&["live-writes", "classify", &ws.path().to_string_lossy()]);
    assert!(out.contains("poke\twrite\tpoke reaches Gitea_Issue.poke, whose connector is a write (it sends POST)"), "{}{}", out, err);
    assert!(out.contains("poke_fragment\twrite\t"), "{}", out);
    assert!(out.contains("version\tread\t"), "{}", out);
    let o = ws.run(&api, &[]);
    assert!(
        o.stdout
            .contains("NOT RUN: poke (write) — writes are not enabled for this run"),
        "{}",
        o.all()
    );
    assert!(
        !api.journal().iter().any(|u| u.path.contains("issue")),
        "{:?}",
        api.journal()
    );
}

/// A document that does not parse fails as it always has: it is not a
/// write that is quietly not run.
#[test]
fn a_document_that_does_not_parse_still_fails() {
    let api = Api::start();
    let ws = Ws::new("cases:\n  - name: broken\n  - name: version\n");
    ws.doc("broken", "query { gitea_version");
    let o = ws.run(&api, &[]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.stdout.contains("FAIL: broken (read)"), "{}", o.all());
    assert!(!o.stdout.contains("NOT RUN"), "{}", o.all());
}

/// A template that names no credential has nothing for the preflight to
/// prove; one that names a credential still needs `accepted`.
#[test]
fn the_preflight_is_skipped_only_when_the_template_names_no_credential() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    // No AUTH_EXPR at all: the template names no credential.
    let t = std::fs::read_to_string(ws.path().join("template.yaml")).unwrap();
    let at = t.find("  - name: AUTH_EXPR").unwrap();
    std::fs::write(ws.path().join("template.yaml"), &t[..at]).unwrap();
    ws.edit(
        "gitea.graphql",
        "      { name: \"Authorization\", value: \"token {{AUTH_EXPR}}\" }\n",
        "",
    );
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.stdout.contains("live: writes: the template's AUTH_EXPR names no credential, so there is nothing for the preflight to prove; it was skipped"), "{}", o.all());
    assert!(!o.stdout.contains("live: check:"), "{}", o.all());
    // Named, and refused by the API: no write.
    let api = Api::start();
    let ws = ready(&api);
    let o = ws.run_with(&api, &["--writes"], |c| {
        c.env("GITEA_TOKEN", "not-the-token");
    });
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("write-credential-unchecked — the credential check ended non-2xx"),
        "{}",
        o.all()
    );
    assert!(api.writes().is_empty());
}

/// A consent field written by hand in a bad shape is refused when the log
/// is read.
#[test]
fn a_hand_written_consent_field_in_a_bad_shape_is_refused() {
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.decide(
        &["--write-target", "sandbox|api.example.com|host-only"],
        "user",
    );
    let dir = ws.path().join(".factory/decisions");
    let f = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| std::fs::read_to_string(p).unwrap().contains("write_target"))
        .unwrap();
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, text.replace("\"sandbox\"", "\"production\"")).unwrap();
    let o = Command::new(bare())
        .args(["decisions", "list"])
        .arg(ws.path())
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    std::fs::write(
        &f,
        text.replace(
            "\"host_only\": true",
            "\"host_only\": true, \"identity\": \"x\"",
        ),
    )
    .unwrap();
    let o = Command::new(bare())
        .args(["decisions", "list"])
        .arg(ws.path())
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

// ── round 3: refused creates, evidence --writes ──────────────────────────────

const REFUSED_YAML: &str = r#"cases:
  - name: current_user
    safety: read
  - name: create_issue
    safety: write
    require: .data.gitea_createIssue.number == null
writes:
  target: scratch
  identity: {from: current_user, path: .data.gitea_currentUser.login}
  scope:
    - {argument: owner, value: sf-scratch}
lifecycles:
  - name: issue
    create: create_issue
    id: .data.gitea_createIssue.number
    refused: "the repository refuses new issues"
"#;

/// A create the lifecycle expects to be refused: REFUSED, neither created
/// nor left behind. One that creates after all fails, goes to the ledger and
/// is left behind (there is no cleanup).
#[test]
fn a_refused_create_is_reported_and_one_that_creates_is_left_behind() {
    let api = Api::start();
    api.behaviour.lock().unwrap().refuse_create = true;
    let ws = Ws::new(REFUSED_YAML);
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains("PASS: create_issue (write)\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("REFUSED: issue — the repository refuses new issues\n"),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("live: writes: 0 created, 0 removed, 0 residue, 0 left behind, 0 possibly left behind\n"), "{}", o.all());
    assert!(!o.stdout.contains("POSSIBLY"), "{}", o.all());
    assert!(ws.ledger().is_empty());
    // The API creates after all.
    api.behaviour.lock().unwrap().refuse_create = false;
    let ws = Ws::new(&REFUSED_YAML.replace(
        "require: .data.gitea_createIssue.number == null",
        "require: .data.gitea_createIssue.title == \"Live write\"",
    ));
    ws.declare_target(&api, "identity:fixture");
    ws.approve();
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.stdout.contains("FAIL: create_issue (write) — lifecycle issue expects the create to be refused, but its answer has a value at .data.gitea_createIssue.number\n"), "{}", o.all());
    assert!(o.stdout.contains("LEFT BEHIND: issue 7 — its lifecycle expected the create to be refused and has no cleanup"), "{}", o.all());
    let ledger = ws.ledger();
    assert_eq!(ledger.len(), 1, "{:?}", ledger);
    assert_eq!(ledger[0]["refused"], true);
    // The contract: one ending, a require, no steps.
    let ws = Ws::new(REFUSED_YAML);
    let rules = |yaml: &str| {
        ws.yaml(yaml);
        ws.rules()
    };
    let v =
        rules(&REFUSED_YAML.replace("    require: .data.gitea_createIssue.number == null\n", ""));
    assert!(
        v.contains("live-lifecycle-refused") && v.contains("so create_issue needs a require:"),
        "{}",
        v
    );
    let v = rules(&REFUSED_YAML.replace("    refused:", "    steps: [current_user]\n    refused:"));
    assert!(
        v.contains("expects its create to be refused, so it has no steps"),
        "{}",
        v
    );
    let v = rules(&REFUSED_YAML.replace("    refused:", "    residue: stays\n    refused:"));
    assert!(
        v.contains("live-lifecycle-teardown") && v.contains("names 2 of cleanup:"),
        "{}",
        v
    );
    assert_eq!(rules(REFUSED_YAML), "[]");
}

/// `evidence --writes` runs live.sh --writes; a refused write run is
/// not_run with the refusal's code, and the layer says whether writes were
/// on. Without the flag nothing changes.
#[test]
fn evidence_writes_runs_the_live_layer_with_writes_and_a_refusal_is_not_run() {
    let ws = Ws::new(LIFECYCLE_YAML);
    let scripts = tempfile::tempdir().unwrap();
    for f in ["compose.sh", "unit.sh", "e2e.sh"] {
        executable(&scripts.path().join(f), "exit 3");
    }
    let args_file = ws.scratch.path().join("live.args");
    executable(
        &scripts.path().join("live.sh"),
        &format!(
            r#"echo "$*" > {}
case "$*" in
  *--writes*) echo "live: writes refused: write-plan-unapproved {} — no decision approves this plan; nothing was sent (not_run)"; exit 3 ;;
  *) echo "live: Apollo Router 2.17.0 against the real API, 1 case(s)"; echo "live: 0 passed, 0 failed, 0 excluded"; exit 0 ;;
esac"#,
            args_file.display(),
            "a".repeat(64)
        ),
    );
    let evidence = |extra: &[&str]| -> serde_json::Value {
        let o = Command::new(bare())
            .arg("evidence")
            .arg(ws.path())
            .arg("--scripts")
            .arg(scripts.path())
            .args(["--only", "live"])
            .args(extra)
            .output()
            .unwrap();
        assert!(o.status.code().is_some(), "{:?}", o);
        serde_json::from_str(
            &std::fs::read_to_string(ws.path().join(".factory/evidence/latest.json")).unwrap(),
        )
        .unwrap()
    };
    let e = evidence(&[]);
    assert!(!std::fs::read_to_string(&args_file)
        .unwrap()
        .contains("--writes"));
    assert_eq!(e["layers"]["live"]["writes_enabled"], false);
    let e = evidence(&["--writes"]);
    assert!(std::fs::read_to_string(&args_file)
        .unwrap()
        .contains("--writes"));
    let live = &e["layers"]["live"];
    assert_eq!(live["writes_enabled"], true);
    assert_eq!(live["status"], "not_run", "{}", live);
    assert!(
        live["reason"]
            .as_str()
            .unwrap()
            .starts_with(&format!("write-plan-unapproved {} (", "a".repeat(64))),
        "{}",
        live
    );
    // An exit-1 refusal is not_run too, never a fail that reads as tested.
    executable(
        &scripts.path().join("live.sh"),
        r#"echo "live: writes refused: write-target-mismatch — this run would write to x; nothing was written"; exit 1"#,
    );
    let e = evidence(&["--writes"]);
    assert_eq!(e["layers"]["live"]["status"], "not_run");
    assert!(e["layers"]["live"]["reason"]
        .as_str()
        .unwrap()
        .starts_with("write-target-mismatch ("));
}

// ── side effects ─────────────────────────────────────────────────────────────

const EDIT_OP: &str = "patch:/repos/{owner}/{repo}/issues/{index}";
const DELETE_OP: &str = "delete:/repos/{owner}/{repo}/issues/{index}";
const RENAME_WHAT: &str = "renames the issue; its watchers are emailed";
const RENAME_BANNER: &str = "SIDE EFFECT — external: renames the issue; its watchers are emailed";

/// An `effects:` block with one entry.
fn effects(operation: &str, effect: &str, what: &str) -> String {
    format!(
        "effects:\n  - operation: \"{}\"\n    effect: {}\n    what: \"{}\"\n",
        operation, effect, what
    )
}

/// LIFECYCLE_YAML, the edit declared a side effect.
fn rename_effect_yaml() -> String {
    format!(
        "{}{}",
        LIFECYCLE_YAML,
        effects(EDIT_OP, "external", RENAME_WHAT)
    )
}

/// LIFECYCLE_YAML with one more case before `writes:`.
fn with_case(yaml: &str, case: &str) -> String {
    assert!(yaml.contains("\nwrites:\n"));
    yaml.replacen("\nwrites:\n", &format!("\n{}writes:\n", case), 1)
}

fn ready_with(api: &Api, yaml: &str) -> Ws {
    let ws = Ws::new(yaml);
    ws.declare_target(api, &format!("identity:{}", LOGIN));
    ws.approve();
    ws
}

impl Ws {
    fn violations(&self) -> Vec<String> {
        self.plan()["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                format!(
                    "{}: {}",
                    v["rule"].as_str().unwrap(),
                    v["message"].as_str().unwrap()
                )
            })
            .collect()
    }

    /// A `--write-effect` record resolved by `by`.
    fn permit(&self, operation: &str, effect: &str, arguments: &[&str], by: &str) {
        let spec = format!("{}|{}", operation, effect);
        // `path=text` is a string literal, as GraphQL writes it; `raw:`
        // passes the value as given.
        let args: Vec<String> = arguments
            .iter()
            .map(|a| match a.strip_prefix("raw:") {
                Some(raw) => format!("--effect-argument={}", raw),
                None => {
                    let (path, value) = a.split_once('=').unwrap();
                    format!("--effect-argument={}=\"{}\"", path, value)
                }
            })
            .collect();
        let mut extra = vec!["--write-effect", spec.as_str()];
        extra.extend(args.iter().map(String::as_str));
        self.decide(&extra, by);
    }
}

const RENAME_LITERALS: [&str; 3] = ["owner=sf-scratch", "repo=scratch", "title=Renamed"];

/// A declared side effect makes its cases writes whatever the verb, and an
/// entry gates them even when the rest of it is malformed.
#[test]
fn a_declared_side_effect_is_never_sent_as_a_read() {
    let api = Api::start();
    let yaml = format!(
        "{}{}",
        LIFECYCLE_YAML,
        effects("get:/version", "residue", "adds a line to the audit log")
    );
    let ws = ready_with(&api, &yaml);
    let dir = ws.path().to_string_lossy().to_string();
    let (_, classes, _) = ws.binary(&["live-writes", "classify", &dir]);
    assert!(
        classes.contains("version\twrite\ttests/live.yaml declares a side effect for get:/version"),
        "{}",
        classes
    );
    assert_eq!(ws.violations(), Vec::<String>::new());
    // A plain run does not send it.
    let o = ws.run(&api, &[]);
    assert!(
        o.stdout
            .contains("NOT RUN: version (write) — writes are not enabled for this run"),
        "{}",
        o.all()
    );
    assert!(!api.journal().iter().any(|u| u.path == "/api/v1/version"));
    // Nor does --writes alone.
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(
            "NOT RUN: version (write) — SIDE EFFECT — residue: adds a line to the audit log; side effects are not enabled for this run"
        ),
        "{}",
        o.all()
    );
    assert!(!api.journal().iter().any(|u| u.path == "/api/v1/version"));
    // With the second switch and the user's decision, it is sent.
    ws.permit("get:/version", "residue", &[], "user");
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(
            "SIDE EFFECT — residue: adds a line to the audit log\nPASS: version (read)\n"
        ),
        "{}",
        o.all()
    );
    assert!(api.journal().iter().any(|u| u.path == "/api/v1/version"));

    // The same request under another field, and one reached below the
    // root, are gated by what the connector sends.
    let ws = Ws::new(&yaml);
    let sdl_path = ws.path().join("gitea.graphql");
    let sdl = std::fs::read_to_string(&sdl_path).unwrap();
    let at = sdl.find("type Query {").expect("a Query type") + "type Query {".len();
    std::fs::write(
        &sdl_path,
        format!(
            "{}\n  gitea_build: String @connect(source: \"gitea\", http: {{ GET: \"/version\" }}, selection: \"version\")\n{}",
            &sdl[..at],
            &sdl[at..]
        )
        .replacen(
            "type Gitea_User {",
            "type Gitea_User {\n  serverVersion: String @connect(source: \"gitea\", http: { GET: \"/version\" }, selection: \"version\")",
            1,
        ),
    )
    .unwrap();
    ws.doc("version", "query { gitea_build }");
    ws.doc(
        "current_user",
        "query { gitea_currentUser { login serverVersion } }",
    );
    let dir = ws.path().to_string_lossy().to_string();
    let (_, classes, _) = ws.binary(&["live-writes", "classify", &dir]);
    for case in ["version", "current_user"] {
        let line = classes
            .lines()
            .find(|l| l.starts_with(&format!("{}\t", case)))
            .unwrap_or("");
        assert!(
            line.starts_with(&format!("{}\twrite\t", case))
                && line.contains("tests/live.yaml declares a side effect for get:/version"),
            "{}: {}",
            case,
            classes
        );
    }
    // A block that cannot be read gates every case.
    for block in [
        "effects: {operation: \"get:/version\", effect: residue, what: x}\n",
        "effects:\n  - effect: residue\n    what: x\n",
    ] {
        let ws = Ws::new(&format!("{}{}", LIFECYCLE_YAML, block));
        let dir = ws.path().to_string_lossy().to_string();
        let (_, classes, _) = ws.binary(&["live-writes", "classify", &dir]);
        assert!(
            classes.contains("version\twrite\ttests/live.yaml's effects: cannot be read")
                && classes.contains("current_user\twrite\t"),
            "{}: {}",
            block,
            classes
        );
        let api = Api::start();
        let o = ws.run(&api, &[]);
        assert_eq!(o.code, Some(3), "{}", o.all());
        assert!(api.journal().is_empty());
    }
    // An entry with no usable effect still gates the case.
    let ws = Ws::new(&format!(
        "{}effects:\n  - operation: \"get:/version\"\n    effect: loud\n",
        LIFECYCLE_YAML
    ));
    let dir = ws.path().to_string_lossy().to_string();
    let (_, classes, _) = ws.binary(&["live-writes", "classify", &dir]);
    assert!(classes.contains("version\twrite\t"), "{}", classes);
}

/// --writes alone sends every write but the one with a side effect, and
/// says so; the lifecycle around it still runs and is torn down.
#[test]
fn without_side_effects_a_side_effect_is_not_sent_and_the_rest_runs() {
    let api = Api::start();
    let ws = ready_with(&api, &rename_effect_yaml());
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "NOT RUN: rename_issue (write) — {}; side effects are not enabled for this run\n",
            RENAME_BANNER
        )),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("live: side effects: 0 sent, 1 not run\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("live: 4 passed, 0 failed, 0 excluded, 1 not run\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue(), delete(7)]);
    assert!(ws.ledger().is_empty());
}

/// --side-effects sends a side effect only under a decision the user
/// approved for that operation, that effect and those literals; anything
/// less refuses the whole run before a request is sent.
#[test]
fn a_side_effect_needs_the_users_decision_for_its_operation_and_literals() {
    let api = Api::start();
    let ws = ready_with(&api, &rename_effect_yaml());
    let dir = ws.path().to_string_lossy().to_string();
    let refused = |why: &str| {
        let o = ws.run(&api, &["--writes", "--side-effects"]);
        assert_eq!(o.code, Some(3), "{}", o.all());
        assert!(
            o.stdout.contains(&format!(
                "live: writes refused: write-effect-unapproved: rename_issue: {}: no decision the user resolved with approve permits external on {}",
                RENAME_BANNER, EDIT_OP
            )),
            "{}",
            o.all()
        );
        assert!(o.stdout.contains(why), "{} not in {}", why, o.all());
        assert!(
            o.stdout.contains(
                "live: writes refused: write-effect-unapproved — 1 case(s) above have a side effect no decision permits"
            ),
            "{}",
            o.all()
        );
        assert!(api.journal().is_empty(), "{:?}", api.journal());
    };
    refused("Record it for the user: graphos-factory-core decisions add");
    // The agent's own approval is not the user's.
    ws.permit(EDIT_OP, "external", &RENAME_LITERALS, "agent");
    refused("it was resolved by agent, not by the user");
    // Another effect than the one tests/live.yaml declares.
    ws.permit(EDIT_OP, "irreversible", &RENAME_LITERALS, "user");
    refused("permits irreversible, and tests/live.yaml says external");
    // A literal the decision does not name.
    ws.permit(
        EDIT_OP,
        "external",
        &["owner=sf-scratch", "repo=scratch", "title=Other"],
        "user",
    );
    refused("does not name title=\"Renamed\"");
    // A rejected record.
    ws.decide_as(
        &[
            "--write-effect",
            &format!("{}|external", EDIT_OP),
            r#"--effect-argument=owner="sf-scratch""#,
            r#"--effect-argument=repo="scratch""#,
            r#"--effect-argument=title="Renamed""#,
        ],
        "user",
        "reject",
    );
    refused("the user chose reject");
    // Another operation's decision.
    ws.permit(DELETE_OP, "external", &RENAME_LITERALS, "user");
    refused("no decision the user resolved with approve permits external");

    // The command the plan prints records exactly what the case needs.
    let plan = ws.plan();
    let row = &plan["effects"][0];
    assert_eq!(row["case"], "rename_issue");
    assert_eq!(row["decision"], serde_json::Value::Null);
    assert_eq!(
        row["literals"],
        serde_json::json!({"owner": "\"sf-scratch\"", "repo": "\"scratch\"", "title": "\"Renamed\""})
    );
    let record = row["record"].as_str().unwrap();
    let command = record.replacen("graphos-factory-core", bare(), 1);
    let o = Command::new("sh").arg("-c").arg(&command).output().unwrap();
    assert!(o.status.success(), "{}: {:?}", command, o);
    // Open, it does not count.
    refused("(never resolved, or reopened)");
    let list = Command::new(bare())
        .args(["decisions", "list", &dir, "--json"])
        .output()
        .unwrap();
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let id = list["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d.get("write_effect").is_some() && d["status"] == "open")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let o = Command::new(bare())
        .args([
            "decisions",
            "resolve",
            &dir,
            "--id",
            &id,
            "--chosen",
            "approve",
            "--by",
            "user",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{:?}", o);
    assert_eq!(ws.plan()["effects"][0]["decision"], id.as_str());

    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains(&format!("{}\nPASS: rename_issue (write)\n", RENAME_BANNER)),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("live: side effects: 1 sent, 0 not run\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![post_issue(), patch(7), delete(7)]);
}

/// A case with a side effect may stand outside every lifecycle; the plan
/// names each literal it sends, and each case needs a decision that names
/// its own.
#[test]
fn a_side_effect_outside_a_lifecycle_runs_with_the_literals_its_decision_names() {
    let api = Api::start();
    let yaml = with_case(
        &rename_effect_yaml(),
        "  - name: ping_issue\n    safety: write\n",
    );
    let ws = Ws::new(&yaml);
    ws.doc(
        "ping_issue",
        r#"mutation { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: "1", title: "Ping") { number title } }"#,
    );
    ws.declare_target(&api, &format!("identity:{}", LOGIN));
    assert_eq!(ws.violations(), Vec::<String>::new());
    ws.approve();
    let o = ws.run(&api, &["--writes", "--dry-run"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    for line in [
        &format!(
            "{}\nWRITE 2: rename_issue — lifecycle issue, step\n",
            RENAME_BANNER
        )[..],
        &format!(
            "{}\nWRITE 3: ping_issue — no lifecycle, a side effect\n",
            RENAME_BANNER
        )[..],
        "  side effect on: patch:/repos/{owner}/{repo}/issues/{index}\n",
        "  literal index = \"1\"\n",
        "  literal title = \"Ping\"\n",
        "  side effect permitted by: no decision yet. Record it for the user:\n",
    ] {
        assert!(o.stdout.contains(line), "{:?} not in {}", line, o.all());
    }
    assert!(api.journal().is_empty());
    // One case permitted is not the other.
    ws.permit(EDIT_OP, "external", &RENAME_LITERALS, "user");
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout.contains("write-effect-unapproved: ping_issue: "),
        "{}",
        o.all()
    );
    assert!(
        !o.stdout.contains("write-effect-unapproved: rename_issue: "),
        "{}",
        o.all()
    );
    // Nor is another issue's number.
    ws.permit(
        EDIT_OP,
        "external",
        &["owner=sf-scratch", "repo=scratch", "index=2", "title=Ping"],
        "user",
    );
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout.contains("does not name index=\"1\""),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty());
    // Nor the same text as another kind of value: 1 is not "1".
    ws.permit(
        EDIT_OP,
        "external",
        &[
            "owner=sf-scratch",
            "repo=scratch",
            "raw:index=1",
            "title=Ping",
        ],
        "user",
    );
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.stdout.contains("does not name index=\"1\""),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty());
    ws.permit(
        EDIT_OP,
        "external",
        &["owner=sf-scratch", "repo=scratch", "index=1", "title=Ping"],
        "user",
    );
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains(&format!("{}\nPASS: ping_issue (write)\n", RENAME_BANNER)),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains("live: side effects: 2 sent, 0 not run\n"),
        "{}",
        o.all()
    );
    assert_eq!(
        api.writes(),
        vec![post_issue(), patch(7), patch(1), delete(7)]
    );
    // Without the second switch neither is sent, and the lifecycle still is.
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains("live: side effects: 0 sent, 2 not run\n"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes()[4..], [post_issue(), delete(8)]);
}

/// Every argument of a case with a side effect is a literal in the
/// document, or comes from what this run created or from the declared
/// identity; a list, another read or a default is refused.
#[test]
fn a_side_effect_takes_no_argument_from_a_list_a_read_or_a_default() {
    let ping = |variables: &str| {
        with_case(
            &rename_effect_yaml(),
            &format!(
                "  - name: list_issues\n    safety: read\n  - name: ping_issue\n    safety: write\n{}",
                variables
            ),
        )
    };
    let by_var = r#"mutation($index: ID!) { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: $index, title: "Ping") { number title } }"#;
    let rule = |ws: &Ws| -> Vec<String> {
        ws.violations()
            .into_iter()
            .filter(|v| v.starts_with("live-effect-argument"))
            .collect()
    };
    // From a list.
    let ws = Ws::new(&ping(
        "    variables:\n      index: {from: list_issues, path: \".data.gitea_listIssues[0].number\"}\n",
    ));
    ws.doc("ping_issue", by_var);
    let v = rule(&ws);
    assert_eq!(v.len(), 1, "{:#?}", v);
    assert!(
        v[0].starts_with("live-effect-argument: ping_issue (side effect) reads index from list_issues at .data.gitea_listIssues[0].number, which is neither a lifecycle's create at its id path nor the identity"),
        "{:#?}",
        v
    );
    // Refused before anything is sent.
    let api = Api::start();
    ws.declare_target(&api, &format!("identity:{}", LOGIN));
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("write-contract-invalid: live-effect-argument"),
        "{}",
        o.all()
    );
    assert!(api.journal().is_empty());
    // Chained by nothing, and a default.
    let ws = Ws::new(&ping(""));
    ws.doc(
        "ping_issue",
        r#"mutation($index: ID! = "3") { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: $index, title: "Ping") { number title } }"#,
    );
    let v = rule(&ws).join("\n");
    assert!(v.contains("ping_issue gives $index a default"), "{}", v);
    assert!(
        v.contains("passes index as $index, which no variables: entry chains"),
        "{}",
        v
    );
    // Inside an input object or a list, a variable is found too.
    let ws = Ws::new(&ping(
        "    variables:\n      t: {from: list_issues, path: \".data.gitea_listIssues[0].number\"}\n",
    ));
    ws.doc(
        "ping_issue",
        r#"mutation($t: String) { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: "1", title: $t) { number title } }"#,
    );
    assert!(
        rule(&ws)
            .join("\n")
            .contains("reads title from list_issues"),
        "{:#?}",
        rule(&ws)
    );
    // The id of what this run created is allowed; another path into the
    // create's answer, or a step's answer, is a value the run picked.
    let ws = Ws::new(&ping(
        "    variables:\n      index: {from: create_issue, path: .data.gitea_createIssue.number}\n",
    ));
    ws.doc("ping_issue", by_var);
    assert_eq!(rule(&ws), Vec::<String>::new());
    for chain in [
        "{from: create_issue, path: \".data.gitea_createIssue.assignees[0].id\"}",
        "{from: rename_issue, path: .data.gitea_editIssue.number}",
    ] {
        let ws = Ws::new(&ping(&format!("    variables:\n      index: {}\n", chain)));
        ws.doc("ping_issue", by_var);
        assert_eq!(rule(&ws).len(), 1, "{}: {:#?}", chain, rule(&ws));
    }
    // An argument the schema defaults, left out of the document, is a value
    // the request carries and the decision could not name.
    let ws = Ws::new(&ping(""));
    let sdl_path = ws.path().join("gitea.graphql");
    let sdl = std::fs::read_to_string(&sdl_path).unwrap();
    let with_default = sdl.replace(
        "gitea_editIssue(owner: String!, repo: String!, index: ID!, title: String)",
        "gitea_editIssue(owner: String!, repo: String!, index: ID!, title: String = \"URGENT\")",
    );
    assert_ne!(sdl, with_default);
    std::fs::write(&sdl_path, with_default).unwrap();
    ws.doc(
        "ping_issue",
        r#"mutation { gitea_editIssue(owner: "sf-scratch", repo: "scratch", index: "1") { number title } }"#,
    );
    assert!(
        rule(&ws).join("\n").contains(
            "ping_issue (side effect) does not pass title, which the schema gives a default"
        ),
        "{:#?}",
        rule(&ws)
    );
    // The declared identity is allowed, at the identity path only.
    let sandbox = |path: &str| {
        ping(&format!(
            "    variables:\n      me: {{from: current_user, path: {}}}\n",
            path
        ))
        .replace("target: scratch", "target: sandbox")
        .replace("  scope:\n    - {argument: owner, value: sf-scratch}\n", "")
    };
    let by_me = r#"mutation($me: String!) { gitea_editIssue(owner: $me, repo: "scratch", index: "1", title: "Ping") { number title } }"#;
    let ws = Ws::new(&sandbox(".data.gitea_currentUser.login"));
    ws.doc("ping_issue", by_me);
    assert_eq!(ws.violations(), Vec::<String>::new());
    let ws = Ws::new(&sandbox(".data.gitea_currentUser.id"));
    ws.doc("ping_issue", by_me);
    assert!(
        rule(&ws)
            .join("\n")
            .contains("reads owner from current_user at .data.gitea_currentUser.id"),
        "{:#?}",
        rule(&ws)
    );
    // Outside a lifecycle the scope pin still holds.
    let ws = Ws::new(&ping(""));
    ws.doc(
        "ping_issue",
        r#"mutation { gitea_editIssue(owner: "someone-else", repo: "scratch", index: "1", title: "Ping") { number title } }"#,
    );
    assert!(
        ws.violations().join("\n").contains(
            "live-lifecycle-scope-mismatch: ping_issue sends owner as \"someone-else\"; writes.scope pins it to the literal \"sf-scratch\""
        ),
        "{:#?}",
        ws.violations()
    );
}

/// A lifecycle whose cleanup has a side effect creates nothing without the
/// second switch, and its ledger entry is replayed only with it.
#[test]
fn a_cleanup_with_a_side_effect_gates_its_lifecycle_and_its_replay() {
    let api = Api::start();
    let yaml = format!(
        "{}{}",
        LIFECYCLE_YAML,
        effects(
            DELETE_OP,
            "external",
            "deletes the issue; its subscribers are emailed"
        )
    );
    let banner = "SIDE EFFECT — external: deletes the issue; its subscribers are emailed";
    let ws = ready_with(&api, &yaml);
    let o = ws.run(&api, &["--writes"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "NOT RUN: create_issue (write) — lifecycle issue's cleanup delete_issue has a side effect ({}), and side effects are not enabled for this run, so nothing is created\n",
            banner
        )),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains(
            "NOT RUN: rename_issue (write) — it chains from create_issue, which was not run\n"
        ),
        "{}",
        o.all()
    );
    assert_eq!(api.writes(), vec![]);
    assert!(ws.ledger().is_empty());

    ws.permit(
        DELETE_OP,
        "external",
        &["owner=sf-scratch", "repo=scratch"],
        "user",
    );
    api.behaviour.lock().unwrap().fail_delete = true;
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.stdout.contains("LEFT BEHIND: issue 7 — "), "{}", o.all());
    assert_eq!(ws.ledger().len(), 1);
    api.behaviour.lock().unwrap().fail_delete = false;
    let sent = api.writes().len();
    // --cleanup alone keeps the entry: its cleanup has a side effect.
    let o = ws.run(&api, &["--cleanup"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "LEFT BEHIND: issue 7 — kept: its cleanup delete_issue has a side effect ({}); run live.sh --cleanup --side-effects\n",
            banner
        )),
        "{}",
        o.all()
    );
    assert_eq!(api.writes().len(), sent);
    assert_eq!(ws.ledger().len(), 1);
    let o = ws.run(&api, &["--cleanup", "--side-effects"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains(&format!(
            "{}\nPASS: delete_issue (write) — cleanup of issue 7\n",
            banner
        )),
        "{}",
        o.all()
    );
    assert_eq!(api.writes().last(), Some(&delete(7)));
    assert!(ws.ledger().is_empty());
}

/// A cleanup whose decision was withdrawn after the create is kept, named.
#[test]
fn cleanup_keeps_an_entry_whose_side_effect_is_no_longer_permitted() {
    let api = Api::start();
    let yaml = format!(
        "{}{}",
        LIFECYCLE_YAML,
        effects(
            DELETE_OP,
            "external",
            "deletes the issue; its subscribers are emailed"
        )
    );
    let ws = ready_with(&api, &yaml);
    ws.permit(
        DELETE_OP,
        "external",
        &["owner=sf-scratch", "repo=scratch"],
        "user",
    );
    api.behaviour.lock().unwrap().fail_delete = true;
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    api.behaviour.lock().unwrap().fail_delete = false;
    // The user's record is gone (reopened, here: removed).
    for e in std::fs::read_dir(ws.path().join(".factory/decisions")).unwrap() {
        let p = e.unwrap().path();
        if std::fs::read_to_string(&p)
            .unwrap()
            .contains("\"write_effect\"")
        {
            std::fs::remove_file(&p).unwrap();
        }
    }
    let sent = api.writes().len();
    let o = ws.run(&api, &["--cleanup", "--side-effects"]);
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("kept: its cleanup delete_issue has a side effect (SIDE EFFECT — external: deletes the issue; its subscribers are emailed), and no decision the user resolved with approve permits external on"),
        "{}",
        o.all()
    );
    assert_eq!(api.writes().len(), sent);
    assert_eq!(ws.ledger().len(), 1);
}

#[test]
fn every_effects_rule_is_reported_and_lint_calls_each_an_error() {
    let yaml = format!(
        r#"{}effects:
  - operation: "{op}"
    effect: loud
    what: "x"
  - operation: "{op}"
    effect: external
    what: "x"
  - operation: "post:/nowhere"
    effect: external
  - effect: external
    what: "x"
"#,
        LIFECYCLE_YAML,
        op = EDIT_OP
    );
    let ws = Ws::new(&yaml);
    let got = ws.violations();
    for want in [
        &format!("live-effects-malformed: effects entry {} has effect \"loud\"; it is external", EDIT_OP)[..],
        &format!("live-effects-malformed: two effects entries name {}", EDIT_OP)[..],
        "live-effects-malformed: effects entry post:/nowhere gives no what:",
        "live-effect-unknown-operation: effects entry post:/nowhere names no selected operation, so it gates no case",
        "live-effects-malformed: effects entry #4 names no operation:",
    ] {
        assert!(
            got.iter().any(|g| g.starts_with(want)),
            "{} not in {:#?}",
            want,
            got
        );
    }
    // The malformed entry still gates its case.
    assert!(
        ws.plan()["gated"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["case"] == "rename_issue"),
        "{}",
        ws.plan()["gated"]
    );
    let (_, lint, _) = ws.binary(&["lint", &ws.path().to_string_lossy(), "--json"]);
    let lint: serde_json::Value = serde_json::from_str(&lint).unwrap();
    for rule in ["live-effects-malformed", "live-effect-unknown-operation"] {
        assert!(
            lint["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["rule"] == rule && f["severity"] == "error"),
            "{}: {}",
            rule,
            lint["findings"]
        );
    }
    // effects: with no writes: block, and one that is not a list.
    std::fs::write(
        ws.path().join("tests/live.yaml"),
        format!(
            "cases:\n  - name: version\n    safety: read\n{}",
            effects("get:/version", "residue", "x")
        ),
    )
    .unwrap();
    assert!(
        ws.violations()
            .join("\n")
            .contains("live-writes-malformed: effects: needs a writes: block"),
        "{:#?}",
        ws.violations()
    );
    std::fs::write(
        ws.path().join("tests/live.yaml"),
        format!("{}effects: all\n", LIFECYCLE_YAML),
    )
    .unwrap();
    assert!(
        ws.violations()
            .join("\n")
            .contains("live-effects-malformed: effects: is not a list"),
        "{:#?}",
        ws.violations()
    );
}

/// The plan hash covers the effects block, and a plan with none keeps the
/// hash it had before the block existed.
#[test]
fn the_hash_covers_the_effects_block_and_is_unmoved_without_one() {
    let api = Api::start();
    let ws = Ws::new(LIFECYCLE_YAML);
    ws.declare_target(&api, &format!("identity:{}", LOGIN));
    let hash = |yaml: &str| -> String {
        std::fs::write(ws.path().join("tests/live.yaml"), yaml).unwrap();
        ws.plan()["hash"].as_str().unwrap().to_string()
    };
    let none = hash(LIFECYCLE_YAML);
    let with = hash(&rename_effect_yaml());
    assert_ne!(none, with);
    let other_words = hash(&format!(
        "{}{}",
        LIFECYCLE_YAML,
        effects(EDIT_OP, "external", "renames the issue")
    ));
    assert_ne!(with, other_words);
    let other_kind = hash(&format!(
        "{}{}",
        LIFECYCLE_YAML,
        effects(EDIT_OP, "irreversible", RENAME_WHAT)
    ));
    assert_ne!(with, other_kind);
    assert_eq!(hash(LIFECYCLE_YAML), none);
    // The pilot's plan, approved before the block existed, is still the
    // plan its decision approves.
    let pilot = repo().join("pilots/graphos/gitea");
    let o = Command::new(bare())
        .args(["live-writes", "plan"])
        .arg(&pilot)
        .env("GITEA_BASE_URL", "http://127.0.0.1:3000/api/v1")
        .output()
        .unwrap();
    let plan: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(plan["approved"], true, "{}", plan["hash"]);
    assert_eq!(plan["effects"], serde_json::json!([]));
    assert_eq!(plan["gated"], serde_json::json!([]));
}

/// evidence carries the effect beside each write's status, and
/// --side-effects reaches live.sh only with --writes.
#[test]
fn evidence_carries_the_effect_beside_the_status() {
    let api = Api::start();
    let ws = ready_with(&api, &rename_effect_yaml());
    let scripts = tempfile::tempdir().unwrap();
    for f in ["compose.sh", "unit.sh", "e2e.sh"] {
        executable(&scripts.path().join(f), "exit 3");
    }
    let out_file = ws.scratch.path().join("live.out");
    let args_file = ws.scratch.path().join("live.args");
    executable(
        &scripts.path().join("live.sh"),
        &format!(
            "echo \"$*\" > {}; cat {}; exit 0",
            args_file.display(),
            out_file.display()
        ),
    );
    let evidence = |stdout: &str, extra: &[&str]| -> (Option<i32>, serde_json::Value) {
        std::fs::write(&out_file, stdout).unwrap();
        let o = Command::new(bare())
            .arg("evidence")
            .arg(ws.path())
            .arg("--scripts")
            .arg(scripts.path())
            .args(["--only", "live"])
            .args(extra)
            .output()
            .unwrap();
        let text = std::fs::read_to_string(ws.path().join(".factory/evidence/latest.json"))
            .unwrap_or_else(|_| "null".to_string());
        (o.status.code(), serde_json::from_str(&text).unwrap())
    };
    let row = |e: &serde_json::Value| -> serde_json::Value {
        e["layers"]["live"]["writes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["case"] == "rename_issue")
            .cloned()
            .unwrap()
    };
    // Not sent: not_run, with the effect and the reason.
    let o = ws.run(&api, &["--writes"]);
    let (_, e) = evidence(&o.stdout, &["--writes"]);
    let r = row(&e);
    assert_eq!(r["status"], "not_run", "{}", r);
    assert_eq!(r["effect"], "external");
    assert_eq!(r["what"], RENAME_WHAT);
    assert!(r["reason"].as_str().unwrap().starts_with(RENAME_BANNER));
    assert_eq!(e["operations"][EDIT_OP]["live"], "not_run");
    assert!(e["layers"]["live"].get("side_effects_enabled").is_none());
    assert_eq!(
        std::fs::read_to_string(&args_file).unwrap().trim(),
        format!("{} --writes", ws.path().display())
    );
    // Sent: pass, and the effect is still beside it.
    ws.permit(EDIT_OP, "external", &RENAME_LITERALS, "user");
    let o = ws.run(&api, &["--writes", "--side-effects"]);
    assert_eq!(o.code, Some(0), "{}", o.all());
    let (_, e) = evidence(&o.stdout, &["--writes", "--side-effects"]);
    let r = row(&e);
    assert_eq!(r["status"], "pass", "{}", r);
    assert_eq!(r["effect"], "external");
    assert_eq!(e["layers"]["live"]["side_effects_enabled"], true);
    assert!(std::fs::read_to_string(&args_file)
        .unwrap()
        .contains("--writes --side-effects"));
    // A write with no declared effect carries none.
    let create = e["layers"]["live"]["writes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["case"] == "create_issue")
        .cloned()
        .unwrap();
    assert!(create.get("effect").is_none(), "{}", create);
    // The evidence file still meets its contract.
    let (_, lint, _) = ws.binary(&["lint", &ws.path().to_string_lossy(), "--json"]);
    let lint: serde_json::Value = serde_json::from_str(&lint).unwrap();
    let contract: Vec<&serde_json::Value> = lint["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["rule"] == "contract" && f["file"] == ".factory/evidence/latest.json")
        .collect();
    assert!(contract.is_empty(), "{:?}", contract);
    // --side-effects alone is refused, and nothing runs.
    std::fs::remove_file(&args_file).unwrap();
    let (code, _) = evidence("", &["--side-effects"]);
    assert_eq!(code, Some(2));
    assert!(!args_file.exists());
}

#[test]
fn decisions_add_validates_and_lists_a_write_effect() {
    let ws = Ws::new(LIFECYCLE_YAML);
    let dir = ws.path().to_string_lossy().to_string();
    let add = |extra: &[&str]| {
        let mut args = vec!["decisions", "add", &dir, "--title", "T"];
        args.extend_from_slice(extra);
        Command::new(bare()).args(&args).output().unwrap()
    };
    let spec = format!("{}|external", EDIT_OP);
    for (extra, msg) in [
        (&["--write-effect", EDIT_OP][..], "expects OPERATION|EFFECT"),
        (
            &["--write-effect", "get:/version|loud"][..],
            "the effect is external, irreversible or residue",
        ),
        (&["--write-effect", "|external"][..], "names no operation"),
        (
            &["--write-effect", &spec, "--effect-argument", "title"][..],
            "--effect-argument expects PATH=VALUE",
        ),
        (
            &[
                "--write-effect",
                &spec,
                "--effect-argument=title=A",
                "--effect-argument=title=B",
            ][..],
            "title already has the value \"A\"",
        ),
        (
            &["--effect-argument=title=A"][..],
            "give --write-effect 'OPERATION|EFFECT' too",
        ),
        (
            &["--write-effect", &spec, "--choice", "yes", "--choice", "no"][..],
            "has exactly the choices approve and reject",
        ),
    ] {
        let o = add(extra);
        assert_eq!(o.status.code(), Some(1), "{:?}: {:?}", extra, o);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains(msg),
            "{:?}: {:?}",
            extra,
            o
        );
    }
    // A value may hold `=`, spaces and quotes.
    let o = add(&[
        "--write-effect",
        &spec,
        "--effect-argument=title=a = 'b' \"c\"",
        "--effect-argument=owner=sf-scratch",
    ]);
    assert!(o.status.success(), "{:?}", o);
    assert!(String::from_utf8_lossy(&o.stderr)
        .contains("counts only once the user resolves the record"));
    let list = Command::new(bare())
        .args(["decisions", "list", &dir, "--json"])
        .output()
        .unwrap();
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let rec = list["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d.get("write_effect").is_some())
        .unwrap();
    assert_eq!(
        rec["write_effect"],
        serde_json::json!({
            "operation": EDIT_OP,
            "effect": "external",
            "arguments": {"owner": "sf-scratch", "title": "a = 'b' \"c\""}
        })
    );
    assert_eq!(
        rec["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["approve", "reject"]
    );
    let text = Command::new(bare())
        .args(["decisions", "list", &dir])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&text.stdout).contains(&format!(
            "write effect: external on {} (owner=sf-scratch, title=a = 'b' \"c\")",
            EDIT_OP
        )),
        "{}",
        String::from_utf8_lossy(&text.stdout)
    );
}
