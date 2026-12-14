//! `live.sh --draft` and the drafter behind it (`scaffold --live`).
//!
//! The drafter is run directly on copies of pilots/graphos/gitea with the
//! live suite removed, with the variable the wrapper sets; the wrapper is run
//! through `live_credential`'s fixture (a local listener as the API, real
//! curl for the check request, stubs for rover and the router) to show the
//! gate: nothing is drafted unless the check ended `accepted`, or when the
//! run that must follow cannot.

use crate::live_credential::{
    api_ok, env, repo, token_ok, Api, Fixture, Stub, CLIENT_ID, CLIENT_SECRET, GOOD,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const GUARD: &str = "GRAPHOS_FACTORY_CORE_LIVE_DRAFT";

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

/// Every file under `root`, by relative path.
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// A copy of the gitea pilot without its live suite.
/// The pilot's issue delete is selected only as its live issue
/// lifecycle's cleanup. These tests are about drafting reads, with the one
/// write (create_issue) the drafter excludes, so they leave it out.
const DELETE: &str = "delete:/repos/{owner}/{repo}/issues/{index}";

fn bare_gitea() -> tempfile::TempDir {
    let ws = tempfile::tempdir().unwrap();
    copy_dir(&repo().join("pilots/graphos/gitea"), ws.path());
    remove_live_suite(ws.path());
    deselect(ws.path(), DELETE);
    ws
}

fn remove_live_suite(ws: &Path) {
    let _ = std::fs::remove_file(ws.join("tests/live.yaml"));
    let _ = std::fs::remove_dir_all(ws.join("tests/live"));
}

/// Replace `from` (which must be there) in the workspace file `rel`.
fn edit(ws: &Path, rel: &str, from: &str, to: &str) {
    let f = ws.join(rel);
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains(from), "{} has no {:?}", rel, from);
    std::fs::write(&f, text.replacen(from, to, 1)).unwrap();
}

/// Set the inventory's `path` for operation `key`.
fn inventory_path(ws: &Path, key: &str, path: &str) {
    let f = ws.join(".factory/inventory.json");
    let mut inv: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    let op = inv["operations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|o| o["key"] == key)
        .unwrap();
    op["path"] = serde_json::Value::from(path);
    std::fs::write(&f, serde_json::to_string_pretty(&inv).unwrap()).unwrap();
}

/// The gitea copy rewired so that values chain on what each parameter
/// names: `user(id)` fills `/users/{id}` (a user's id), `listIssues(id)`
/// fills `/repositories/{repository_id}/issues` (a repository's id: the
/// operation returns issues, the parameter names a repository), and
/// `issue(issueId)` fills `/issues/{issueId}`, chained from listIssues'
/// items (a chain two deep).
fn chainable(ws: &Path) {
    edit(
        ws,
        "gitea.graphql",
        "gitea_user(\n    \"username of the user whose data is to be listed\"\n    username: String!",
        "gitea_user(\n    id: ID!",
    );
    edit(
        ws,
        "gitea.graphql",
        "GET: \"/users/{$args.username}\"",
        "GET: \"/users/{$args.id}\"",
    );
    inventory_path(ws, "get:/users/{username}", "/users/{id}");
    edit(
        ws,
        "gitea.graphql",
        "gitea_listIssues(\n    \"owner of the repo\"\n    owner: String!\n    \"name of the repo\"\n    repo: String!",
        "gitea_listIssues(\n    id: ID!",
    );
    edit(
        ws,
        "gitea.graphql",
        "GET: \"/repos/{$args.owner}/{$args.repo}/issues\"",
        "GET: \"/repositories/{$args.id}/issues\"",
    );
    inventory_path(
        ws,
        "get:/repos/{owner}/{repo}/issues",
        "/repositories/{repository_id}/issues",
    );
    edit(
        ws,
        "gitea.graphql",
        "gitea_issue(\n    \"owner of the repo\"\n    owner: String!\n    \"name of the repo\"\n    repo: String!\n    \"index of the issue to get\"\n    index: ID!",
        "gitea_issue(\n    issueId: ID!",
    );
    edit(
        ws,
        "gitea.graphql",
        "GET: \"/repos/{$args.owner}/{$args.repo}/issues/{$args.index}\"",
        "GET: \"/issues/{$args.issueId}\"",
    );
    inventory_path(
        ws,
        "get:/repos/{owner}/{repo}/issues/{index}",
        "/issues/{issueId}",
    );
}

/// selection.yaml with `key` no longer included.
fn deselect(ws: &Path, key: &str) {
    let f = ws.join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&f).unwrap();
    let at = text.find(&format!("  \"{}\":\n", key)).unwrap();
    let inc = at + text[at..].find("include: true").unwrap();
    let mut out = text.clone();
    out.replace_range(inc..inc + "include: true".len(), "include: false");
    std::fs::write(&f, out).unwrap();
}

struct Drafter {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn draft(ws: &Path, args: &[&str], guard: Option<&str>) -> Drafter {
    let mut c = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"));
    c.arg("scaffold").arg(ws).arg("--live").args(args);
    c.env_remove(GUARD);
    if let Some(g) = guard {
        c.env(GUARD, g);
    }
    let o = c.output().unwrap();
    Drafter {
        code: o.status.code(),
        stdout: String::from_utf8_lossy(&o.stdout).to_string(),
        stderr: String::from_utf8_lossy(&o.stderr).to_string(),
    }
}

fn accepted(ws: &Path, args: &[&str]) -> Drafter {
    let d = draft(ws, args, Some("accepted"));
    assert_eq!(d.code, Some(0), "{}\n{}", d.stdout, d.stderr);
    d
}

fn read(ws: &Path, rel: &str) -> String {
    std::fs::read_to_string(ws.join(rel)).unwrap()
}

fn live_yaml(ws: &Path) -> serde_json::Value {
    graphos_factory_core::yaml::parse(&read(ws, "tests/live.yaml")).unwrap()
}

fn case_names(ws: &Path) -> Vec<String> {
    live_yaml(ws)["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect()
}

/// Every drafted document parses and validates against the workspace's
/// schema.
fn assert_documents_valid(ws: &Path, cases: &[String]) {
    let sdl = read(ws, "gitea.graphql");
    let schema = apollo_compiler::validation::Valid::assume_valid(
        apollo_compiler::Schema::parse(&sdl, "gitea.graphql").unwrap(),
    );
    for c in cases {
        let rel = format!("tests/live/{}.graphql", c);
        let text = read(ws, &rel);
        if let Err(e) =
            apollo_compiler::ExecutableDocument::parse_and_validate(&schema, &text, &rel)
        {
            panic!("{} does not validate: {}\n{}", rel, e, text);
        }
    }
}

// ── the guard ────────────────────────────────────────────────────────────────

#[test]
fn the_drafter_refuses_without_the_variable_live_sh_sets_and_writes_nothing() {
    let ws = bare_gitea();
    let before = tree(ws.path());
    for guard in [None, Some(""), Some("1"), Some("yes")] {
        for args in [&[][..], &["--dry-run"][..], &["--json"][..]] {
            let d = draft(ws.path(), args, guard);
            assert_eq!(d.code, Some(3), "{:?} {:?}: {}", guard, args, d.stderr);
            assert!(d.stdout.is_empty(), "{}", d.stdout);
            assert!(
                d.stderr.contains("run live.sh --draft (not_run)"),
                "{}",
                d.stderr
            );
        }
    }
    assert_eq!(tree(ws.path()), before);
}

// ── what is drafted ──────────────────────────────────────────────────────────

#[test]
fn reads_become_cases_the_write_an_exclusion_and_an_unchainable_read_is_left() {
    let ws = bare_gitea();
    let d = accepted(ws.path(), &[]);
    assert_eq!(
        case_names(ws.path()),
        ["version", "search_repos", "current_user"]
    );
    let live = live_yaml(ws.path());
    assert_eq!(
        live["exclusions"],
        serde_json::json!([{
            "operation": "post:/repos/{owner}/{repo}/issues",
            "reason": "a write: not sent to a live account by a drafted suite"
        }])
    );
    for c in live["cases"].as_array().unwrap() {
        assert_eq!(c["safety"], "read");
        assert!(c.get("require").is_none(), "a drafted require: {}", c);
        assert!(c.get("variables").is_none(), "{}", c);
    }
    // The left operations: named with their arguments, and nothing on disk.
    for line in [
        "live: draft: needs a value: get:/users/{username} — username (username: no earlier case's response carries it on the entity its parameter names)",
        "live: draft: needs a value: get:/repos/{owner}/{repo}/issues — owner, repo (",
        "live: draft: 3 case(s) drafted (0 chained), 1 exclusion(s) added, 4 operation(s) left for a person; wrote tests/live/version.graphql, tests/live/search_repos.graphql, tests/live/current_user.graphql, tests/live.yaml",
    ] {
        assert!(d.stdout.contains(line), "{}\n---\n{}", line, d.stdout);
    }
    let docs: Vec<String> = std::fs::read_dir(ws.path().join("tests/live"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(docs.len(), 3, "{:?}", docs);
    // The header says what a draft claims.
    let text = read(ws.path(), "tests/live.yaml");
    assert!(text.starts_with("# Live smoke tests, drafted by `live.sh --draft`"));
    assert!(text.contains("No `require:` is drafted"), "{}", text);
    assert_documents_valid(ws.path(), &case_names(ws.path()));
    // A scalar root field takes no selection set; an object one selects
    // scalars, nested objects, and never an argument.
    assert!(read(ws.path(), "tests/live/version.graphql")
        .contains("query Version {\n  gitea_version\n}\n"));
    let search = read(ws.path(), "tests/live/search_repos.graphql");
    // A list read whose selection names a page size asks for a few items.
    assert!(search.contains("  gitea_searchRepos(limit: 5) {\n    ok\n    data {\n      id\n      owner {\n        id\n        login\n"), "{}", search);
    assert!(
        d.stdout
            .contains("live: draft: case search_repos (get:/repos/search), page size limit: 5\n"),
        "{}",
        d.stdout
    );
}

#[test]
fn a_relationship_field_is_never_selected() {
    let ws = bare_gitea();
    chainable(ws.path());
    accepted(ws.path(), &[]);
    // list_issues and issue reach Gitea_RepositoryMeta, whose ownerUser
    // carries its own @connect: one request per parent.
    let issue = read(ws.path(), "tests/live/issue.graphql");
    assert!(
        issue.contains(
            "    repository {\n      id\n      name\n      owner\n      fullName\n    }\n"
        ),
        "{}",
        issue
    );
    for c in case_names(ws.path()) {
        let doc = read(ws.path(), &format!("tests/live/{}.graphql", c));
        assert!(
            !doc.contains("ownerUser"),
            "{} selects ownerUser:\n{}",
            c,
            doc
        );
    }
}

#[test]
fn a_by_id_read_is_chained_from_a_list_and_a_chain_two_deep_follows_its_source() {
    let ws = bare_gitea();
    chainable(ws.path());
    let d = accepted(ws.path(), &[]);
    assert_eq!(
        case_names(ws.path()),
        [
            "version",
            "search_repos",
            "current_user",
            "list_issues",
            "user",
            "issue"
        ]
    );
    let live = live_yaml(ws.path());
    let vars = |name: &str| {
        live["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()["variables"]
            .clone()
    };
    // A user's id from a list item of users (search_repos' owners), not
    // current_user's single object: a list item comes first.
    assert_eq!(
        vars("user"),
        serde_json::json!({"id": {"from": "search_repos", "path": ".[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"owner\"][\"id\"]"}})
    );
    // listIssues returns issues, but its `id` fills `{repository_id}`: a
    // repository's id, never an issue's or a user's.
    assert_eq!(
        vars("list_issues"),
        serde_json::json!({"id": {"from": "search_repos", "path": ".[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"id\"]"}})
    );
    // issue's source is itself chained, and precedes it.
    assert_eq!(
        vars("issue"),
        serde_json::json!({"issueId": {"from": "list_issues", "path": ".[\"data\"][\"gitea_listIssues\"][0][\"id\"]"}})
    );
    assert!(
        read(ws.path(), "tests/live/issue.graphql")
            .contains("query Issue($issueId: ID!) {\n  gitea_issue(issueId: $issueId) {\n"),
        "{}",
        read(ws.path(), "tests/live/issue.graphql")
    );
    assert!(d.stdout.contains("live: draft: case issue (get:/repos/{owner}/{repo}/issues/{index}), chained: $issueId from list_issues .[\"data\"][\"gitea_listIssues\"][0][\"id\"]\n"), "{}", d.stdout);
    // repo(owner, repo): nothing carries a repository's `owner` or `repo` as
    // a value of that entity, so nothing at all is drafted for it.
    assert!(
        d.stdout
            .contains("live: draft: needs a value: get:/repos/{owner}/{repo} — owner, repo ("),
        "{}",
        d.stdout
    );
    assert!(!ws.path().join("tests/live/repo.graphql").exists());
    assert_documents_valid(ws.path(), &case_names(ws.path()));
    // The jq paths work as written.
    let response = r#"{"data":{"gitea_searchRepos":{"data":[{"id":"7","owner":{"id":"3"}}]}}}"#;
    let out = Command::new("jq")
        .arg("-c")
        .arg(".[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"owner\"][\"id\"]")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(response.as_bytes())?;
            c.wait_with_output()
        })
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "\"3\"");

    let json = draft(ws.path(), &["--dry-run", "--json"], Some("accepted"));
    let v: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(
        v["drafted"],
        serde_json::json!([]),
        "a second run drafts nothing"
    );
}

/// A bare `id` is chained only on what the parameter it fills names (the
/// first real run chained an amenity's id into `/listings/{listingId}`), and
/// never when the parameter names no entity. Every other name is held to
/// the same entity: a `title` for `/milestones/{title}` is no issue's title.
#[test]
fn a_value_is_chained_only_from_the_entity_its_parameter_names() {
    let ws = bare_gitea();
    chainable(ws.path());
    // `user(id)` sent as `?id=`: a one-word query parameter names nothing.
    edit(
        ws.path(),
        "gitea.graphql",
        "GET: \"/users/{$args.id}\"",
        "GET: \"/users\"\n        queryParams: \"id: $args.id\"",
    );
    inventory_path(ws.path(), "get:/users/{username}", "/users");
    // `issue(title)` filling `/projects/{title}`: issues (and their
    // milestones) have titles, a project is another entity.
    edit(
        ws.path(),
        "gitea.graphql",
        "gitea_issue(\n    issueId: ID!",
        "gitea_issue(\n    title: String!",
    );
    edit(
        ws.path(),
        "gitea.graphql",
        "GET: \"/issues/{$args.issueId}\"",
        "GET: \"/projects/{$args.title}\"",
    );
    inventory_path(
        ws.path(),
        "get:/repos/{owner}/{repo}/issues/{index}",
        "/projects/{title}",
    );
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(d.stdout.contains("live: draft: needs a value: get:/users/{username} — id (id: the parameter it fills names no entity a response could carry, so it is never chained)\n"), "{}", d.stdout);
    assert!(d.stdout.contains("live: draft: needs a value: get:/repos/{owner}/{repo}/issues/{index} — title (title: no earlier case's response carries it on the entity its parameter names)\n"), "{}", d.stdout);
    // listIssues' `id` still fills a repository id.
    assert!(d.stdout.contains("live: draft: case list_issues (get:/repos/{owner}/{repo}/issues), chained: $id from search_repos .[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"id\"]"), "{}", d.stdout);
}

#[test]
fn the_inventory_s_link_fact_chains_a_by_id_read_whose_argument_has_another_name() {
    let ws = bare_gitea();
    // `User.login` names get:/users/{username}: the fact the inventory
    // builder attaches when a property matches a by-id path parameter.
    let f = ws.path().join(".factory/inventory.json");
    let mut inv: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    inv["shapes"]["User"]["properties"]["login"]["candidate_entity_link"] = serde_json::json!({
        "operation": "get:/users/{username}", "parameter": "username", "list_context": false
    });
    std::fs::write(&f, serde_json::to_string_pretty(&inv).unwrap()).unwrap();
    let d = accepted(ws.path(), &["--dry-run", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&d.stdout).unwrap();
    let user = v["drafted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["operation"] == "get:/users/{username}")
        .unwrap_or_else(|| panic!("not drafted: {}", d.stdout));
    // Through searchRepos' list (data[] > owner, a $ref to User): the
    // first source the fact reaches.
    assert_eq!(
        user["variables"],
        serde_json::json!({"username": {"from": "search_repos", "path": ".[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"owner\"][\"login\"]"}})
    );
    assert_eq!(user["depth"], 1);
}

/// The first wire step is skipped only when it is the envelope the
/// selection names for the source: a fact whose path starts with any other
/// undeclared property maps nothing, even when the rest of the path would
/// land on a real field.
#[test]
fn a_link_fact_s_first_step_is_skipped_only_for_the_named_envelope() {
    let ws = bare_gitea();
    let f = ws.path().join(".factory/inventory.json");
    let mut inv: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    // searchRepos' answer behind a `wrapper` property, written inline so
    // the fact sits on the operation's own shape.
    let mut user = inv["shapes"]["User"].clone();
    user["properties"]["login"]["candidate_entity_link"] = serde_json::json!({
        "operation": "get:/users/{username}", "parameter": "username", "list_context": false
    });
    let mut repo_shape = inv["shapes"]["Repository"].clone();
    repo_shape["properties"]["owner"] = user;
    inv["shapes"]["Wrapped"] = serde_json::json!({"type": "object", "properties": {"wrapper": {
        "type": "object", "properties": {"data": {"type": "array", "items": repo_shape}}
    }}});
    for op in inv["operations"].as_array_mut().unwrap() {
        if op["key"] == "get:/repos/search" {
            op["response"]["shape_ref"] = serde_json::json!("#/shapes/Wrapped");
        }
    }
    std::fs::write(&f, serde_json::to_string_pretty(&inv).unwrap()).unwrap();
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(
        !d.stdout.contains("live: draft: case user "),
        "{}",
        d.stdout
    );
    // Named as the envelope, `wrapper` is skipped and the rest maps.
    edit(
        ws.path(),
        ".factory/selection.yaml",
        "    response:\n      envelope: \"data\"",
        "    response:\n      envelope: \"wrapper\"",
    );
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(d.stdout.contains("live: draft: case user (get:/users/{username}), chained: $username from search_repos .[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"owner\"][\"login\"]\n"), "{}", d.stdout);
}

#[test]
fn a_cycle_is_refused_and_nothing_is_drafted_for_either_side() {
    let ws = bare_gitea();
    chainable(ws.path());
    // listIssues now fills a user's id (`/users/{user_id}/issues`), and
    // user(id) can take one only from listIssues' items: with searchRepos
    // and currentUser out, each needs the other.
    edit(
        ws.path(),
        "gitea.graphql",
        "GET: \"/repositories/{$args.id}/issues\"",
        "GET: \"/users/{$args.id}/issues\"",
    );
    inventory_path(
        ws.path(),
        "get:/repos/{owner}/{repo}/issues",
        "/users/{user_id}/issues",
    );
    deselect(ws.path(), "get:/repos/search");
    deselect(ws.path(), "get:/user");
    let d = accepted(ws.path(), &[]);
    assert!(d.stdout.contains("live: draft: needs a value: get:/repos/{owner}/{repo}/issues — id (id: only from a cycle, get:/repos/{owner}/{repo}/issues -> "), "{}", d.stdout);
    assert!(d.stdout.contains("live: draft: needs a value: get:/users/{username} — id (id: only from a cycle, get:/users/{username} -> get:/repos/{owner}/{repo}/issues -> get:/users/{username})\n"), "{}", d.stdout);
    assert_eq!(case_names(ws.path()), ["version"]);
}

#[test]
fn a_second_draft_changes_nothing() {
    let ws = bare_gitea();
    chainable(ws.path());
    accepted(ws.path(), &[]);
    let once = tree(ws.path());
    let d = accepted(ws.path(), &[]);
    assert_eq!(tree(ws.path()), once);
    assert!(d.stdout.contains("live: draft: 0 case(s) drafted (0 chained), 0 exclusion(s) added, 1 operation(s) left for a person; nothing written\n"), "{}", d.stdout);
}

#[test]
fn dry_run_writes_nothing_and_says_what_it_would_draft() {
    let ws = bare_gitea();
    let before = tree(ws.path());
    let d = accepted(ws.path(), &["--dry-run"]);
    assert_eq!(tree(ws.path()), before);
    assert!(
        d.stdout
            .contains("live: draft: case version (get:/version)\n"),
        "{}",
        d.stdout
    );
    assert!(
        d.stdout
            .ends_with("4 operation(s) left for a person; dry run, nothing written\n"),
        "{}",
        d.stdout
    );
}

#[test]
fn an_existing_live_yaml_keeps_every_byte_and_its_cases_serve_as_sources() {
    let ws = tempfile::tempdir().unwrap();
    copy_dir(&repo().join("pilots/graphos/gitea"), ws.path());
    // user(id), filling a user's id; the other documents still validate.
    edit(
        ws.path(),
        "gitea.graphql",
        "gitea_user(\n    \"username of the user whose data is to be listed\"\n    username: String!",
        "gitea_user(\n    id: ID!",
    );
    edit(
        ws.path(),
        "gitea.graphql",
        "GET: \"/users/{$args.username}\"",
        "GET: \"/users/{$args.id}\"",
    );
    inventory_path(ws.path(), "get:/users/{username}", "/users/{id}");
    deselect(ws.path(), DELETE);
    // The pilot's suite without its user and create_issue cases.
    let original = read(ws.path(), "tests/live.yaml");
    let cut = |text: &str, from: &str, to: &str| -> String {
        let a = text.find(from).unwrap();
        let b = a + text[a..].find(to).unwrap();
        format!("{}{}", &text[..a], &text[b..])
    };
    let trimmed = cut(
        &original,
        "  - name: create_issue\n",
        "  - name: current_user\n",
    );
    let trimmed = cut(
        &trimmed,
        "  - name: user\n",
        "  - name: issue_repository_owner\n",
    );
    std::fs::write(ws.path().join("tests/live.yaml"), &trimmed).unwrap();
    std::fs::remove_file(ws.path().join("tests/live/user.graphql")).unwrap();
    std::fs::remove_file(ws.path().join("tests/live/create_issue.graphql")).unwrap();
    // The other cases name list_issues and issue in their documents, so
    // they are accounted for whatever their arguments are now.
    let d = accepted(ws.path(), &[]);
    let after = read(ws.path(), "tests/live.yaml");
    // The user case chains from an EXISTING case: issue_repository_owner's
    // document is the only one that selects a user's id (ownerUser { id }).
    let appended_case = "  - name: user\n    safety: read\n    variables:\n      id:\n        from: issue_repository_owner\n        path: \".[\\\"data\\\"][\\\"gitea_issue\\\"][\\\"repository\\\"][\\\"ownerUser\\\"][\\\"id\\\"]\"\n";
    let tail = "\nexclusions: []\n";
    assert!(
        trimmed.ends_with(tail),
        "{:?}",
        &trimmed[trimmed.len() - 40..]
    );
    // The cases list ends where the pilot's writes: block begins; the case
    // is appended there, and the exclusion to the list at the end.
    let at = trimmed.find("\n\nwrites:").unwrap() + 1;
    let head = &trimmed[..at];
    let expected = format!(
        "{}{}{}\nexclusions:\n  - operation: \"post:/repos/{{owner}}/{{repo}}/issues\"\n    reason: \"a write: not sent to a live account by a drafted suite\"\n",
        head,
        appended_case,
        &trimmed[at..trimmed.len() - tail.len()]
    );
    assert_eq!(after, expected, "{}", d.stdout);
    assert!(
        after.starts_with(head),
        "every byte before the appended lines is kept"
    );
    assert_documents_valid(ws.path(), &["user".to_string()]);
}

#[test]
fn a_name_already_taken_by_a_document_gets_a_suffix_and_the_document_is_untouched() {
    let ws = bare_gitea();
    std::fs::create_dir_all(ws.path().join("tests/live")).unwrap();
    // A stray document with no case does not account for its operation.
    std::fs::write(
        ws.path().join("tests/live/version.graphql"),
        "query { gitea_version }\n",
    )
    .unwrap();
    accepted(ws.path(), &[]);
    assert_eq!(
        read(ws.path(), "tests/live/version.graphql"),
        "query { gitea_version }\n"
    );
    assert_eq!(
        case_names(ws.path()),
        ["version_2", "search_repos", "current_user"]
    );
}

#[test]
fn an_inline_cases_list_with_entries_is_refused_with_nothing_written() {
    let ws = bare_gitea();
    std::fs::write(
        ws.path().join("tests/live.yaml"),
        "cases: [{name: ping}]\nexclusions: []\n",
    )
    .unwrap();
    let before = tree(ws.path());
    let d = draft(ws.path(), &[], Some("accepted"));
    assert_eq!(d.code, Some(1), "{}", d.stdout);
    assert!(d.stderr.contains("is written inline"), "{}", d.stderr);
    assert_eq!(tree(ws.path()), before);
}

// ── live.sh --draft: the gate ────────────────────────────────────────────────

/// A fixture for a plain run, its live suite removed.
fn gate() -> Fixture {
    let f = Fixture::new().plain();
    remove_live_suite(f.ws.path());
    deselect(f.ws.path(), DELETE);
    f
}

fn assert_nothing_drafted(f: &Fixture) {
    assert!(!f.ws.path().join("tests/live.yaml").exists());
    assert!(!f.ws.path().join("tests/live").exists());
}

#[test]
fn no_credential_drafts_nothing_and_is_not_run() {
    let stub = Stub::start(api_ok());
    let f = gate();
    let o = f.run(&["--draft"], &env(&[("GITEA_BASE_URL", &stub.base())]));
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.verdict().starts_with("live: check: unset: "),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("live: draft: not drafted: the credential check ended unset, not accepted; a live case is drafted only when the credential has just worked, so nothing was written\n"), "{}", o.all());
    assert_nothing_drafted(&f);
    assert!(!o.argv.contains("--live"), "the drafter ran: {}", o.argv);
    assert!(!o.env.contains("=== router"), "the router started");
}

#[test]
fn a_rejected_credential_drafts_nothing_and_fails() {
    let stub = Stub::start(api_ok());
    let f = gate();
    let o = f.run(
        &["--draft"],
        &env(&[
            ("GITEA_TOKEN", "not-the-token"),
            ("GITEA_BASE_URL", &stub.base()),
        ]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.verdict().starts_with("live: check: non-2xx: "),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("live: draft: not drafted: the credential check ended non-2xx, not accepted"),
        "{}",
        o.all()
    );
    assert_nothing_drafted(&f);
    assert!(!o.argv.contains("--live"), "{}", o.argv);
}

#[test]
fn an_unchecked_credential_is_not_enough_to_draft() {
    let stub = Stub::start(api_ok());
    let f = gate();
    // No selected GET that needs nothing: no request can test the value.
    for key in ["get:/version", "get:/repos/search", "get:/user"] {
        deselect(f.ws.path(), key);
    }
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(
        o.verdict().starts_with("live: check: unchecked: "),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.contains(
            "live: draft: not drafted: the credential check ended unchecked, not accepted"
        ),
        "{}",
        o.all()
    );
    assert_nothing_drafted(&f);
    assert!(stub.requests().is_empty());
}

#[test]
fn a_run_that_could_not_follow_drafts_nothing_and_sends_nothing() {
    let stub = Stub::start(api_ok());
    // The license: not_run, before the check request.
    let f = gate();
    let o = f.run(
        &["--draft"],
        &env(&[
            ("GITEA_TOKEN", GOOD),
            ("GITEA_BASE_URL", &stub.base()),
            ("APOLLO_ELV2_LICENSE", ""),
        ]),
    );
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.stdout.contains("live: draft: not drafted: the run that follows a draft composes and runs the router, which needs the Elastic License v2 accepted (above), so nothing was drafted or sent (not_run)\n"), "{}", o.all());
    assert_nothing_drafted(&f);
    // rover missing: the shims' directory and the system's, nothing else.
    let f = gate();
    std::fs::remove_file(f.bin.path().join("rover")).unwrap();
    let o = f.run(
        &["--draft"],
        &env(&[
            ("GITEA_TOKEN", GOOD),
            ("GITEA_BASE_URL", &stub.base()),
            ("PATH", &format!("{}:/usr/bin:/bin", f.bin.path().display())),
        ]),
    );
    assert_eq!(o.code, Some(127), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: draft: not drafted: the run that follows a draft needs rover"),
        "{}",
        o.all()
    );
    assert_nothing_drafted(&f);
    // The router not cached.
    let f = gate();
    std::fs::remove_file(f.scratch.path().join("cache/router-2.17.0")).unwrap();
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(127), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: draft: not drafted: the run that follows a draft needs the router"),
        "{}",
        o.all()
    );
    assert_nothing_drafted(&f);
    // --record without the WireMock jar.
    let f = gate();
    let o = f.run(
        &["--draft", "--record"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(127), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: draft: not drafted: --record needs"),
        "{}",
        o.all()
    );
    assert_nothing_drafted(&f);
    assert!(
        stub.requests().is_empty(),
        "a request was sent: {:?}",
        stub.requests().len()
    );
}

#[test]
fn draft_with_check_or_dry_run_alone_is_a_usage_error() {
    let f = gate();
    let o = f.run(&["--draft", "--check"], &[]);
    assert_eq!(o.code, Some(2), "{}", o.all());
    let o = f.run(&["--dry-run"], &[]);
    assert_eq!(o.code, Some(2), "{}", o.all());
    let o = f.run(&["--draft", "--json"], &[]);
    assert_eq!(o.code, Some(2), "{}", o.all());
    assert!(
        o.stderr.contains("--json belongs to --check"),
        "{}",
        o.all()
    );
    assert_nothing_drafted(&f);
}

#[test]
fn accepted_drafts_then_runs_every_drafted_case_at_once() {
    let stub = Stub::start(api_ok());
    let f = gate();
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    let out = &o.stdout;
    let at = |s: &str| {
        out.find(s)
            .unwrap_or_else(|| panic!("{:?} not in:\n{}", s, out))
    };
    // The check, then the draft, then the run, in that order.
    let check =
        at("live: check: accepted: GET get:/user answered 200 with GITEA_TOKEN from environment\n");
    let drafted = at("live: draft: 3 case(s) drafted (0 chained), 1 exclusion(s) added, 4 operation(s) left for a person; wrote ");
    let run = at("live: Apollo Router 2.17.0 against the real API, 3 case(s)\n");
    assert!(check < drafted && drafted < run);
    for c in ["version", "search_repos", "current_user"] {
        at(&format!("PASS: {} (read)\n", c));
    }
    at("EXCLUDED: post:/repos/{owner}/{repo}/issues — a write: not sent to a live account by a drafted suite\n");
    at("live: 3 passed, 0 failed, 1 excluded\nlive: all 3 drafted case(s) passed on their first run\n");
    // One check request: the run does not check the credential again.
    assert_eq!(stub.requests().len(), 1);
}

/// The value the check settled is the one the run uses: an OAuth grant is
/// asked once, not again when the run starts.
#[test]
fn the_credential_the_check_settled_is_not_resolved_again_for_the_run() {
    let stub = Stub::start(Api {
        token: token_ok(""),
        api_status: None,
    });
    let f = gate();
    let o = f.run(
        &["--draft"],
        &env(&[
            ("GITEA_BASE_URL", &stub.base()),
            ("GITEA_TOKEN_OAUTH_TOKEN_URL", &stub.token_url()),
            ("GITEA_TOKEN_OAUTH_CLIENT_ID", CLIENT_ID),
            ("GITEA_TOKEN_OAUTH_CLIENT_SECRET", CLIENT_SECRET),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout.contains("live: 3 passed, 0 failed, 1 excluded\n"),
        "{}",
        o.stdout
    );
    // The grant, then the check request: two, and the router saw the token.
    assert_eq!(stub.requests().len(), 2, "{}", o.all());
    assert!(
        !o.stdout.contains("live: credential GITEA_TOKEN from"),
        "{}",
        o.stdout
    );
    let router_env = o.env.split("=== router").nth(1).unwrap_or("");
    assert!(
        router_env.contains(&format!("GITEA_TOKEN={}", GOOD)),
        "the router did not get the token"
    );
}

#[test]
fn a_drafted_case_that_fails_on_its_first_run_is_kept_and_named() {
    let stub = Stub::start(api_ok());
    let f = gate();
    chainable(f.ws.path());
    // The stand-in router answers every query `{"data":{"ok":1}}`, so a
    // chained case's path resolves to null: what an empty account does.
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.stdout.contains("FAIL: list_issues (read) — variable $id resolved to null from search_repos (.[\"data\"][\"gitea_searchRepos\"][\"data\"][0][\"id\"])\n"), "{}", o.stdout);
    // issue did not fail on its own: its source did, and the summary says
    // so apart, so a person fixes one case, not two.
    assert!(o.stdout.contains("live: 3 passed, 3 failed, 1 excluded\nlive: drafted case(s) that failed on their first run, kept for a person (seed the data a chain reads, fix the case, or replace it with an exclusion): list_issues user\nlive: drafted case(s) not run because the case they chain from failed, kept; fix that case first: issue (from list_issues)\n"), "{}", o.stdout);
    for c in ["list_issues", "user", "issue"] {
        assert!(f
            .ws
            .path()
            .join(format!("tests/live/{}.graphql", c))
            .exists());
    }
}

#[test]
fn dry_run_through_live_sh_is_gated_and_writes_and_runs_nothing() {
    let stub = Stub::start(api_ok());
    let f = gate();
    // No rover needed for a dry run.
    std::fs::remove_file(f.bin.path().join("rover")).unwrap();
    let o = f.run(
        &["--draft", "--dry-run"],
        &env(&[
            ("GITEA_TOKEN", GOOD),
            ("GITEA_BASE_URL", &stub.base()),
            ("PATH", &format!("{}:/usr/bin:/bin", f.bin.path().display())),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: draft: case version (get:/version)\n"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains("; dry run, nothing written\n"),
        "{}",
        o.stdout
    );
    assert_nothing_drafted(&f);
    assert!(!o.env.contains("=== router"));
    // And still gated: a rejected credential prints no plan.
    let o = f.run(
        &["--draft", "--dry-run"],
        &env(&[("GITEA_TOKEN", "nope"), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(!o.stdout.contains("live: draft: case "), "{}", o.stdout);
}

/// After a drafted run, the evidence the live layer records leaves
/// `live-unaccounted` on exactly the operations the draft left for a
/// person: the drafted ones ran, the write is excluded.
#[test]
fn lint_s_live_unaccounted_names_exactly_what_the_draft_left() {
    let stub = Stub::start(api_ok());
    let f = gate();
    let vars = env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]);
    let o = f.run(&["--draft"], &vars);
    assert_eq!(o.code, Some(0), "{}", o.all());
    let mut c = Command::new(f.scratch.path().join("factory-bin"));
    c.arg("evidence")
        .arg(f.ws.path())
        .arg("--only")
        .arg("live")
        .arg("--scripts")
        .arg(env!("GRAPHOS_FACTORY_CORE_SCRIPTS_DIR"));
    let o = f.run_command(c, &vars);
    let evidence: serde_json::Value =
        serde_json::from_str(&read(f.ws.path(), ".factory/evidence/latest.json"))
            .unwrap_or_else(|e| panic!("{}: {}", e, o.all()));
    assert_eq!(evidence["layers"]["live"]["status"], "pass", "{}", o.all());
    let mut c = Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"));
    c.arg("lint").arg(f.ws.path()).arg("--json");
    let lint = c.output().unwrap();
    let findings: serde_json::Value = serde_json::from_slice(&lint.stdout)
        .unwrap_or_else(|e| panic!("{}: {}", e, String::from_utf8_lossy(&lint.stdout)));
    let mut unaccounted: Vec<String> = findings["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["rule"] == "live-unaccounted")
        .map(|x| {
            x["message"]
                .as_str()
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .to_string()
        })
        .collect();
    unaccounted.sort();
    assert_eq!(
        unaccounted,
        [
            "get:/repos/{owner}/{repo}",
            "get:/repos/{owner}/{repo}/issues",
            "get:/repos/{owner}/{repo}/issues/{index}",
            "get:/users/{username}",
        ]
    );
    for key in ["get:/version", "get:/repos/search", "get:/user"] {
        assert_eq!(evidence["operations"][key]["live"], "pass", "{}", key);
    }
    assert_eq!(
        evidence["operations"]["post:/repos/{owner}/{repo}/issues"]["live"],
        "excluded"
    );
}

/// A draft with exclusions and no case still creates a file that reads
/// back (`cases: []`): the first real run, on a workspace whose reads all
/// need a value, refused its own new file.
#[test]
fn a_new_file_with_no_drafted_case_is_written_with_an_empty_cases_list() {
    let ws = bare_gitea();
    for key in ["get:/version", "get:/repos/search", "get:/user"] {
        deselect(ws.path(), key);
    }
    let d = accepted(ws.path(), &[]);
    assert!(d.stdout.contains("live: draft: 0 case(s) drafted (0 chained), 1 exclusion(s) added, 4 operation(s) left for a person; wrote tests/live.yaml\n"), "{}", d.stdout);
    let live = live_yaml(ws.path());
    assert_eq!(live["cases"], serde_json::json!([]));
    assert_eq!(live["exclusions"].as_array().unwrap().len(), 1);
    assert!(!ws.path().join("tests/live").exists());
}

/// An existing case a person marked `safety: write-safe` runs anyway, so
/// its response may be a source; a `safety: write` one may not.
#[test]
fn an_existing_write_safe_case_may_be_a_source_and_a_write_case_may_not() {
    let ws = tempfile::tempdir().unwrap();
    copy_dir(&repo().join("pilots/graphos/gitea"), ws.path());
    edit(
        ws.path(),
        "gitea.graphql",
        "gitea_user(\n    \"username of the user whose data is to be listed\"\n    username: String!",
        "gitea_user(\n    id: ID!",
    );
    edit(
        ws.path(),
        "gitea.graphql",
        "GET: \"/users/{$args.username}\"",
        "GET: \"/users/{$args.id}\"",
    );
    inventory_path(ws.path(), "get:/users/{username}", "/users/{id}");
    // Only create_issue's document selects a user's id; the user case and
    // the relationship case are gone.
    edit(
        ws.path(),
        "tests/live/create_issue.graphql",
        "user { login }",
        "user { id login }",
    );
    let text = read(ws.path(), "tests/live.yaml");
    let a = text.find("  - name: user\n").unwrap();
    let text = text[..a].to_string() + "\nexclusions: []\n";
    std::fs::write(ws.path().join("tests/live.yaml"), &text).unwrap();
    std::fs::remove_file(ws.path().join("tests/live/user.graphql")).unwrap();
    std::fs::remove_file(ws.path().join("tests/live/issue_repository_owner.graphql")).unwrap();
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(
        d.stdout
            .contains("live: draft: needs a value: get:/users/{username} — id ("),
        "{}",
        d.stdout
    );
    edit(
        ws.path(),
        "tests/live.yaml",
        "    safety: write   #",
        "    safety: write-safe   #",
    );
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(d.stdout.contains("live: draft: case user (get:/users/{username}), chained: $id from create_issue .[\"data\"][\"gitea_createIssue\"][\"user\"][\"id\"]\n"), "{}", d.stdout);
}

// ── a read is a read ─────────────────────────────────────────────────────────

/// A case is drafted only when the selection says Query, the inventory does
/// not read the operation as a write, and the connector sends GET (or a
/// verb the inventory records as a read). Each failed test is the
/// exclusion's reason; nothing that writes is ever drafted or sent.
#[test]
fn a_write_selected_as_a_query_is_excluded_on_every_leg() {
    // The inventory reads it as a write (POST), selected as a Query.
    let ws = bare_gitea();
    edit(
        ws.path(),
        ".factory/selection.yaml",
        "graphql: { root: mutation, name: createIssue }",
        "graphql: { root: query, name: createIssue }",
    );
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(d.stdout.contains("live: draft: exclusion post:/repos/{owner}/{repo}/issues — selected as a Query, but the inventory reads it as a write: not sent by a drafted suite\n"), "{}", d.stdout);
    // No root at all is no read.
    let ws = bare_gitea();
    edit(
        ws.path(),
        ".factory/selection.yaml",
        "graphql: { root: query, name: version }",
        "graphql: { name: version }",
    );
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(d.stdout.contains("live: draft: exclusion get:/version — no graphql.root: query in selection.yaml, so it is not a read a drafted suite may send\n"), "{}", d.stdout);
    // A GET in the inventory whose connector sends DELETE.
    let ws = bare_gitea();
    edit(
        ws.path(),
        "gitea.graphql",
        "http: { GET: \"/user\" }",
        "http: { DELETE: \"/user\" }",
    );
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(d.stdout.contains("live: draft: exclusion get:/user — its connector sends DELETE, and the inventory does not record that as a read: not sent by a drafted suite\n"), "{}", d.stdout);
    assert!(!d.stdout.contains("case current_user"), "{}", d.stdout);
}

/// A non-GET the inventory records as a read of that very verb (a
/// supplement's `x-semantics: read`) is a read: drafted. Without that
/// record it is excluded.
#[test]
fn a_post_the_inventory_records_as_a_read_is_a_read() {
    let ws = bare_gitea();
    // currentUser as a POST lookup.
    edit(
        ws.path(),
        "gitea.graphql",
        "http: { GET: \"/user\" }",
        "http: { POST: \"/user\" }",
    );
    let set = |semantics: &str| {
        let f = ws.path().join(".factory/inventory.json");
        let mut inv: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        for op in inv["operations"].as_array_mut().unwrap() {
            if op["key"] == "get:/user" {
                op["method"] = serde_json::json!("post");
                op["semantics"] = serde_json::json!(semantics);
            }
        }
        std::fs::write(&f, serde_json::to_string_pretty(&inv).unwrap()).unwrap();
    };
    set("write");
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(
        d.stdout.contains("live: draft: exclusion get:/user — selected as a Query, but the inventory reads it as a write: not sent by a drafted suite\n"),
        "{}",
        d.stdout
    );
    set("read");
    let d = accepted(ws.path(), &["--dry-run"]);
    assert!(
        d.stdout
            .contains("live: draft: case current_user (get:/user)\n"),
        "{}",
        d.stdout
    );
}

/// A drafted read selects only what the root field's own connector maps:
/// a field the type has and the connector does not map would be fetched
/// through another connector, once per item.
#[test]
fn a_drafted_read_selects_only_what_its_connector_maps() {
    let ws = bare_gitea();
    edit(
        ws.path(),
        "gitea.graphql",
        "        owner {\n          id\n          login\n          loginName: login_name\n",
        "        owner {\n          id\n          login\n",
    );
    accepted(ws.path(), &[]);
    let search = read(ws.path(), "tests/live/search_repos.graphql");
    let owner = &search[search.find("      owner {").unwrap()..];
    let owner = &owner[..owner.find("      }").unwrap()];
    assert!(owner.contains("        login\n"), "{}", owner);
    assert!(
        !owner.contains("loginName"),
        "an unmapped field is selected:\n{}",
        search
    );
    // currentUser's connector maps loginName: there it is selected.
    assert!(read(ws.path(), "tests/live/current_user.graphql").contains("    loginName\n"));
}

/// `@inaccessible` (here imported under another name), `@external` and
/// `@requires` fields are never selected: the router rejects them.
#[test]
fn an_inaccessible_field_is_never_selected_whatever_its_imported_name() {
    let ws = bare_gitea();
    edit(
        ws.path(),
        "gitea.graphql",
        "@link(url: \"https://specs.apollo.dev/federation/v2.12\", import: [\"@key\"])",
        "@link(url: \"https://specs.apollo.dev/federation/v2.12\", import: [\"@key\", { name: \"@inaccessible\", as: \"@hidden\" }])",
    );
    edit(
        ws.path(),
        "gitea.graphql",
        "\n  email: String\n",
        "\n  email: String @hidden\n",
    );
    accepted(ws.path(), &[]);
    let user = read(ws.path(), "tests/live/current_user.graphql");
    assert!(user.contains("    login\n"), "{}", user);
    assert!(!user.contains("email"), "{}", user);
}

// ── writes are all or nothing, and only inside the workspace ─────────────────

#[test]
fn a_failed_write_leaves_nothing_and_the_next_run_takes_the_same_names() {
    let ws = bare_gitea();
    std::fs::create_dir_all(ws.path().join("tests")).unwrap();
    let live = ws.path().join("tests/live.yaml");
    std::fs::write(&live, "cases: []\nexclusions: []\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    let before = tree(ws.path());
    let d = draft(ws.path(), &[], Some("accepted"));
    assert_eq!(d.code, Some(1), "{}", d.stdout);
    assert!(
        d.stderr.contains(
            "rolled back: nothing this run created is left, and tests/live.yaml is as it was"
        ),
        "{}",
        d.stderr
    );
    assert_eq!(tree(ws.path()), before);
    assert!(!ws.path().join("tests/live").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    accepted(ws.path(), &[]);
    assert_eq!(
        case_names(ws.path()),
        ["version", "search_repos", "current_user"]
    );
}

#[test]
fn a_stray_document_identical_to_the_draft_is_reused() {
    let first = bare_gitea();
    accepted(first.path(), &[]);
    let ws = bare_gitea();
    std::fs::create_dir_all(ws.path().join("tests/live")).unwrap();
    std::fs::copy(
        first.path().join("tests/live/version.graphql"),
        ws.path().join("tests/live/version.graphql"),
    )
    .unwrap();
    let d = accepted(ws.path(), &[]);
    assert_eq!(
        case_names(ws.path()),
        ["version", "search_repos", "current_user"]
    );
    assert!(
        d.stdout.contains(
            "live: draft: case version (get:/version), its document already there byte for byte\n"
        ),
        "{}",
        d.stdout
    );
    assert!(
        !d.stdout.contains("tests/live/version.graphql,"),
        "{}",
        d.stdout
    );
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_under_tests_is_refused_and_nothing_is_written_outside() {
    for link in [
        "tests/live",
        "tests/live.yaml",
        "tests/live/version.graphql",
        "tests",
    ] {
        let ws = bare_gitea();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        if link == "tests/live.yaml" || link.ends_with(".graphql") {
            std::fs::write(&target, "outside\n").unwrap();
        } else {
            std::fs::create_dir_all(&target).unwrap();
        }
        let at = ws.path().join(link);
        if link == "tests" {
            std::fs::remove_dir_all(&at).unwrap();
        }
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &at).unwrap();
        let before = tree(outside.path());
        let d = draft(ws.path(), &[], Some("accepted"));
        assert_eq!(d.code, Some(1), "{}: {}", link, d.stdout);
        assert!(
            d.stderr.contains("is a symbolic link"),
            "{}: {}",
            link,
            d.stderr
        );
        assert_eq!(tree(outside.path()), before, "{} wrote outside", link);
    }
}

#[test]
fn a_splice_refusal_names_what_stopped_it() {
    let ws = bare_gitea();
    std::fs::create_dir_all(ws.path().join("tests")).unwrap();
    std::fs::write(
        ws.path().join("tests/live.yaml"),
        "\"cases\":\n  - name: ping\nexclusions: []\n",
    )
    .unwrap();
    let before = tree(ws.path());
    let d = draft(ws.path(), &[], Some("accepted"));
    assert_eq!(d.code, Some(1), "{}", d.stdout);
    assert!(
        d.stderr
            .contains("(a quoted key (`\"cases\":` or `\"exclusions\":`) stopped it)"),
        "{}",
        d.stderr
    );
    assert_eq!(tree(ws.path()), before);
}

// ── the gate and the run around the draft ────────────────────────────────────

/// A local server that answers every request with `answer` (a full HTTP
/// response), counting them.
fn fixed_server(answer: &'static str) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = n.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = s.write_all(answer.as_bytes());
        }
    });
    (port, n)
}

#[test]
fn a_200_that_is_not_json_or_a_redirect_drafts_nothing() {
    let (port, _) = fixed_server("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 27\r\nConnection: close\r\n\r\n<html>Please sign in</html>");
    let f = gate();
    let base = format!("http://127.0.0.1:{}/api/v1", port);
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &base)]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.verdict().starts_with("live: check: accepted: "),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("live: draft: not drafted: the check request answered 200, but not with JSON (content type text/html): a sign-in page or a proxy answers like that, so it does not show that the API accepts the credential; nothing was written\n"), "{}", o.all());
    assert_nothing_drafted(&f);
    // A redirect is not followed: it is a non-2xx, and the credential goes
    // nowhere else.
    let (port, n) = fixed_server("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let f = gate();
    let base = format!("http://127.0.0.1:{}/api/v1", port);
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &base)]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.verdict()
            .starts_with("live: check: non-2xx: GET get:/user answered 302"),
        "{}",
        o.all()
    );
    assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_nothing_drafted(&f);
}

/// The check request never sends an operation the user selected as a
/// Mutation, or one the inventory reads as a write; with none left the
/// check is `unchecked` and nothing is drafted.
#[test]
fn the_check_request_is_never_a_write() {
    let stub = Stub::start(api_ok());
    let f = gate();
    edit(
        f.ws.path(),
        ".factory/selection.yaml",
        "graphql: { root: query, name: currentUser }",
        "graphql: { root: mutation, name: currentUser }",
    );
    let o = f.run(
        &["--check"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert!(!o.stdout.contains("(get:/user;"), "{}", o.all());
    for name in ["version", "searchRepos"] {
        edit(
            f.ws.path(),
            ".factory/selection.yaml",
            &format!("graphql: {{ root: query, name: {} }}", name),
            &format!("graphql: {{ root: mutation, name: {} }}", name),
        );
    }
    let before = stub.requests().len();
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(3), "{}", o.all());
    assert!(o.verdict().contains("are selected as a Mutation or read by the inventory as a write (never sent to check a credential)"), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: draft: not drafted: the credential check ended unchecked"),
        "{}",
        o.all()
    );
    assert_eq!(stub.requests().len(), before, "a request was sent");
    assert_nothing_drafted(&f);
}

/// Whatever can fail before the first case is checked before the check
/// request: a busy port or a failed composition leaves the workspace byte
/// for byte as it was, with nothing sent.
#[test]
fn a_busy_port_or_a_failed_composition_drafts_nothing_and_sends_nothing() {
    let stub = Stub::start(api_ok());
    for broken in ["port", "compose"] {
        let f = gate();
        let curl = f.bin.path().join("curl");
        if broken == "port" {
            let text = std::fs::read_to_string(&curl).unwrap();
            std::fs::write(
                &curl,
                text.replacen(
                    "  *) exit 7 ;;",
                    "  *\"localhost:4000/\"*) exit 0 ;;\n  *) exit 7 ;;",
                    1,
                ),
            )
            .unwrap();
        } else {
            crate::live_credential::executable(
                &f.bin.path().join("rover"),
                "echo 'composition failed' >&2; exit 1",
            );
        }
        let before = tree(f.ws.path());
        let o = f.run(
            &["--draft"],
            &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
        );
        assert_eq!(o.code, Some(1), "{}: {}", broken, o.all());
        assert!(o.stdout.contains("live: draft: not drafted: the run could not be prepared (above), so nothing was drafted or sent\n"), "{}: {}", broken, o.all());
        assert_eq!(tree(f.ws.path()), before, "{}", broken);
        assert!(stub.requests().is_empty(), "{}: a request was sent", broken);
    }
}

/// The router not starting after the draft: no drafted case ran, so the
/// files this invocation drafted are removed and tests/live.yaml is put
/// back byte for byte.
#[test]
fn a_run_that_stops_before_its_first_case_removes_what_it_drafted() {
    let stub = Stub::start(api_ok());
    let f = gate();
    // An existing suite with a comment, so "put back" is byte for byte.
    std::fs::create_dir_all(f.ws.path().join("tests")).unwrap();
    std::fs::write(
        f.ws.path().join("tests/live.yaml"),
        "# kept as it is\ncases: []\nexclusions: []\n",
    )
    .unwrap();
    crate::live_credential::executable(&f.scratch.path().join("cache/router-2.17.0"), "exit 1");
    let before = tree(f.ws.path());
    let o = f.run(
        &["--draft"],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(
        o.stdout
            .contains("live: draft: case version (get:/version)\n"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("live: router exited before it reported healthy\n"),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("live: draft: removed: the run stopped before its first case (above), so the drafted case(s) version search_repos current_user never ran; the files this invocation drafted are deleted and tests/live.yaml is as it was\n"), "{}", o.all());
    assert_eq!(tree(f.ws.path()), before);
}

/// A guard value inherited from the caller reaches no child of live.sh.
#[test]
fn an_inherited_guard_reaches_no_child() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new().plain();
    let o = f.run(
        &[],
        &env(&[
            ("GITEA_TOKEN", GOOD),
            ("GITEA_BASE_URL", &stub.base()),
            (GUARD, "accepted"),
        ]),
    );
    assert_eq!(o.code, Some(0), "{}", o.all());
    assert!(o.env.contains("=== bin"), "no child ran");
    assert!(
        !o.env.contains(GUARD),
        "the guard reached a child:\n{}",
        o.env
    );
}

/// An empty `data` the router produced by nulling a value the schema
/// refuses says why, from `extensions.valueCompletion`; the verdict is the
/// same FAIL.
#[test]
fn empty_data_names_the_value_the_router_refused() {
    let stub = Stub::start(api_ok());
    let f = Fixture::new().plain();
    let curl = f.bin.path().join("curl");
    let text = std::fs::read_to_string(&curl).unwrap();
    std::fs::write(&curl, text.replace(
        r#"echo '{"data":{"ok":1}}'"#,
        r#"echo '{"data":null,"extensions":{"valueCompletion":[{"message":"Null value found for non-nullable type T_Kind","path":["t_items",2,"kind"]}]}}'"#,
    )).unwrap();
    let o = f.run(
        &[],
        &env(&[("GITEA_TOKEN", GOOD), ("GITEA_BASE_URL", &stub.base())]),
    );
    assert_eq!(o.code, Some(1), "{}", o.all());
    assert!(o.stdout.contains("FAIL: ping (read) — empty data: the router nulled the result (extensions.valueCompletion): Null value found for non-nullable type T_Kind at t_items.2.kind\n"), "{}", o.all());
}
