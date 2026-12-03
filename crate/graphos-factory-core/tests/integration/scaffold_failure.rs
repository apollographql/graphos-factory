//! `scaffold` under a failure model read from the body (ADR 0146): the
//! success samples leave the signal out (or carry its success value), the
//! unit entry declares the one problem that absence raises, an e2e case
//! stubs the in-band failure, and lint's `unit-expected-problem` holds
//! every declared problem to that one.
use serde_json::{json, Value};
use std::path::Path;

const WORKSPACE: &str = "contract_version: 1\nservice: widget_co\ndirectory: widget-co\ntype_prefix: Widget_Co\nfield_prefix: widget_co\nskill:\n  name: example\n  version: 0.1.0\nsource_kind: rest\nconnect_spec: v0.3\nfederation_version: \"2.12.0\"\nintake: spec\ncreated_at: 2026-09-08T00:00:00Z\n";

const TEMPLATE: &str = "variables:\n  - name: BASE_URL\n    test_default: \"https://api.widgets.test\"\n  - name: AUTH_EXPR\n    test_default: \"{$env.WIDGET_TOKEN}\"\n";

/// `{{JOB_FAILURE}}` is the job operation's own `failure:` block.
const SELECTION: &str = concat!(
    "contract_version: 1\n",
    "defaults:\n  failure:\n    signal: http-status\n    confirmed: true\n",
    "operations:\n",
    "  \"get:/jobs/{id}\":\n    include: true\n    graphql: { root: query, name: getJob }\n{{JOB_FAILURE}}",
    "  \"get:/tasks/{id}\":\n    include: true\n    graphql: { root: query, name: getTask }\n",
    "    failure:\n      signal: body-code\n      path: result\n      success: ok\n      message: reason\n      confirmed: true\n",
    "  \"get:/health\":\n    include: true\n    graphql: { root: query, name: health }\n",
    "    failure:\n      signal: error-object\n      path: error\n      confirmed: true\n",
    "  \"get:/plain/{id}\":\n    include: true\n    graphql: { root: query, name: getPlain }\n",
);

const JOB_FAILURE: &str = "    failure:\n      signal: error-object\n      path: status.error\n      message: status.error.message\n      code: status.error.code\n      confirmed: true\n";

const SDL: &str = r#"extend schema
  @link(url: "https://specs.apollo.dev/federation/v2.12", import: ["@key"])
  @link(url: "https://specs.apollo.dev/connect/v0.3", import: ["@source", "@connect"])

@source(
  name: "widget_co"
  http: {
    baseURL: "{{BASE_URL}}"
    headers: [
      { name: "Authorization", value: "Bearer {{AUTH_EXPR}}" }
    ]
  }
)

type Widget_Co_Job {
  id: ID
  status: Widget_Co_JobStatus
}

type Widget_Co_JobStatus {
  state: String
  error: Widget_Co_JobError
}

type Widget_Co_JobError {
  code: String
  message: String
}

type Widget_Co_Task {
  id: ID
  result: String
}

type Widget_Co_Health {
  up: Boolean
  error: Widget_Co_JobError
}

type Query {
  widget_co_getJob(id: ID!): Widget_Co_Job
    @connect(
      source: "widget_co"
      http: { GET: "/jobs/{$args.id}" }
      selection: """
      id
      status {
        state
        error {
          code
          message
        }
      }
      """
    )
  widget_co_getTask(id: ID!): Widget_Co_Task
    @connect(
      source: "widget_co"
      http: { GET: "/tasks/{$args.id}" }
      selection: """
      id
      result
      """
    )
  widget_co_health: Widget_Co_Health
    @connect(
      source: "widget_co"
      http: { GET: "/health" }
      selection: """
      up
      error {
        code
        message
      }
      """
    )
  widget_co_getPlain(id: ID!): Widget_Co_Task
    @connect(
      source: "widget_co"
      http: { GET: "/plain/{$args.id}" }
      selection: """
      id
      result
      """
    )
}
"#;

fn op(key: &str, path: &str, id: &str, shape: &str, param: bool) -> Value {
    json!({"key": key, "operation_id": id, "method": "GET", "path": path, "semantics": "read",
        "provenance": "spec", "confidence": 1,
        "parameters": if param { json!([{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}]) } else { json!([]) },
        "request_body": null,
        "response": {"status": "200", "envelope": null, "shape_ref": format!("#/shapes/{}", shape), "list": false},
        "errors": [], "support": "supported", "support_reason": null})
}

fn inventory() -> Value {
    json!({"contract_version": 1, "api": {"title": "Widget Co", "base_urls": ["https://api.widgets.test"]},
        "operations": [
            op("get:/jobs/{id}", "/jobs/{id}", "getJob", "Job", true),
            op("get:/tasks/{id}", "/tasks/{id}", "getTask", "Task", true),
            op("get:/health", "/health", "health", "Health", false),
            op("get:/plain/{id}", "/plain/{id}", "getPlain", "Task", true),
        ],
        "shapes": {
            "Job": {"type": "object", "properties": {"id": {"type": "string"}, "status": {"$ref": "#/shapes/JobStatus"}}},
            "JobStatus": {"type": "object", "properties": {
                "state": {"type": "string", "enum": ["CANCELED", "SUCCEEDED", "FAILED"]},
                "error": {"$ref": "#/shapes/JobError"}}},
            "JobError": {"type": "object", "properties": {"code": {"type": "string"}, "message": {"type": "string"}}},
            "Task": {"type": "object", "properties": {"id": {"type": "string"},
                "result": {"type": "string", "enum": ["error", "ok"]}, "reason": {"type": "string"}}},
            "Health": {"type": "object", "properties": {"up": {"type": "boolean"}, "error": {"$ref": "#/shapes/JobError"}}}
        },
        "unresolved": []})
}

fn workspace(job_failure: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let w = |rel: &str, text: &str| {
        let f = dir.path().join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    };
    w("widget-co.graphql", SDL);
    w("template.yaml", TEMPLATE);
    w(".factory/workspace.yaml", WORKSPACE);
    w(
        ".factory/selection.yaml",
        &SELECTION.replace("{{JOB_FAILURE}}", job_failure),
    );
    w(
        ".factory/inventory.json",
        &graphos_factory_core::json::pretty(&inventory()),
    );
    dir
}

fn scaffold(dir: &Path, args: &[&str]) -> i32 {
    let mut argv: Vec<String> = vec![dir.to_string_lossy().to_string()];
    argv.extend(args.iter().map(|a| a.to_string()));
    graphos_factory_core::cmd::scaffold::main(&argv)
}

fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("{}: {}", rel, e))
}

fn read_json(dir: &Path, rel: &str) -> Value {
    serde_json::from_str(&read(dir, rel)).unwrap_or_else(|e| panic!("{}: {}", rel, e))
}

fn suite(dir: &Path) -> Value {
    graphos_factory_core::yaml::parse(&read(dir, "tests/widget-co.connector.yaml"))
        .expect("the suite is valid YAML")
}

fn unit_entry(dir: &Path, target: &str) -> Value {
    suite(dir)["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["target"].as_str() == Some(target))
        .cloned()
        .unwrap_or_else(|| panic!("no unit entry targets {}", target))
}

fn unit_body(entry: &Value) -> Value {
    serde_json::from_str(entry["apiResponseBody"].as_str().unwrap()).unwrap()
}

/// The JSON plan for one case, from `scaffold --dry-run --json`.
fn notes(dir: &Path, args: &[&str]) -> Vec<String> {
    let mut argv: Vec<String> = vec![dir.to_string_lossy().to_string()];
    argv.extend(args.iter().map(|a| a.to_string()));
    argv.extend(["--dry-run".to_string(), "--json".to_string()]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg("scaffold")
        .args(&argv)
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{}: {}", e, String::from_utf8_lossy(&out.stdout)));
    v["written"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|p| p["notes"].as_array().cloned().unwrap_or_default())
        .filter_map(|n| n.as_str().map(str::to_string))
        .collect()
}

fn lint_rule(dir: &Path, rule: &str) -> Vec<String> {
    graphos_factory_core::lint::lint_workspace(
        dir,
        &graphos_factory_core::lint::LintOptions {
            schemas_dir: None,
            skip_evidence: true,
            target: &graphos_factory_core::target::BARE,
        },
    )
    .findings
    .into_iter()
    .filter(|f| f.rule == rule)
    .map(|f| f.message)
    .collect()
}

#[test]
fn an_error_object_success_leaves_the_object_out_and_declares_the_problem_it_raises() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &[]), 0);

    // The e2e success stub: the sampler filled `status.error` from the
    // shape; a success does not carry it.
    let stub = read_json(dir, "tests/fixtures/mappings/get_job.json");
    let status = &stub["response"]["jsonBody"]["status"];
    assert!(status.get("error").is_none(), "{}", stub);
    assert_eq!(
        status["state"], "CANCELED",
        "the rest of the body stays sampled"
    );

    // The unit entry: the same body, the problem the selection's read of
    // the absent object raises, and a connectorResponse without it.
    let entry = unit_entry(dir, "Query.widget_co_getJob");
    assert!(unit_body(&entry)["status"].get("error").is_none());
    assert_eq!(
        entry["expect"]["problems"],
        json!([{"contains_message": "Property .error not found", "path": "status.error"}]),
        "{}",
        entry
    );
    let mapped: Value =
        serde_json::from_str(entry["expect"]["connectorResponse"].as_str().unwrap()).unwrap();
    assert_eq!(mapped["status"], json!({"state": "CANCELED"}), "{}", mapped);

    // The scaffold's own declaration is the one lint accepts.
    assert_eq!(
        lint_rule(dir, "unit-expected-problem"),
        Vec::<String>::new()
    );
}

#[test]
fn an_error_object_model_gets_an_in_band_failure_case_apart_from_the_success_case() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &[]), 0);

    let doc = read(dir, "tests/cases/get_job_failure.graphql");
    assert!(
        doc.starts_with("# expect-upstream-status: 200\n"),
        "the source answers the failure 200: {}",
        doc
    );
    assert!(doc.contains("id: \"id-200\""), "{}", doc);
    let stub = read_json(dir, "tests/fixtures/mappings/get_job_failure.json");
    assert_eq!(stub["response"]["status"], 200);
    assert_eq!(stub["request"]["urlPath"], "/jobs/id-200");
    assert_ne!(
        stub["request"],
        read_json(dir, "tests/fixtures/mappings/get_job.json")["request"],
        "the two stubs never match the same request"
    );
    let error = &stub["response"]["jsonBody"]["status"]["error"];
    assert!(
        error["message"].is_string() && error["code"].is_string(),
        "{}",
        stub
    );
    // No unit entry for it: the runner asserts that a 200 is a success.
    let targets: Vec<String> = suite(dir)["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["target"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        targets
            .iter()
            .filter(|t| *t == "Query.widget_co_getJob")
            .count(),
        1
    );
    // The case answers what `failure-signal-untested` asks for.
    assert!(
        !lint_rule(dir, "failure-signal-untested")
            .iter()
            .any(|m| m.contains("get:/jobs")),
        "{:?}",
        lint_rule(dir, "failure-signal-untested")
    );
}

#[test]
fn a_body_code_success_carries_the_success_value_and_its_failure_another_documented_one() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &[]), 0);

    // The sampler picks the enum's first value, `error`; the model says a
    // success carries `ok`.
    let stub = read_json(dir, "tests/fixtures/mappings/get_task.json");
    assert_eq!(stub["response"]["jsonBody"]["result"], "ok", "{}", stub);
    let entry = unit_entry(dir, "Query.widget_co_getTask");
    assert_eq!(unit_body(&entry)["result"], "ok");
    assert!(entry["expect"].get("problems").is_none(), "{}", entry);

    let failed = read_json(dir, "tests/fixtures/mappings/get_task_failure.json");
    assert_eq!(
        failed["response"]["jsonBody"]["result"], "error",
        "{}",
        failed
    );
    assert!(failed["response"]["jsonBody"]["reason"].is_string());
}

#[test]
fn an_http_status_operation_gets_no_failure_case_and_its_samples_are_unchanged() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &[]), 0);
    assert!(dir.join("tests/cases/get_plain.graphql").exists());
    assert!(!dir.join("tests/cases/get_plain_failure.graphql").exists());
    let entry = unit_entry(dir, "Query.widget_co_getPlain");
    assert!(entry["expect"].get("problems").is_none());
}

#[test]
fn an_unconfirmed_model_is_ignored_and_said_so() {
    let ws = workspace(&JOB_FAILURE.replace("confirmed: true", "confirmed: false"));
    let dir = ws.path();
    let n = notes(dir, &["--op", "get:/jobs/{id}"]);
    assert!(
        n.iter()
            .any(|m| m.contains("is not confirmed, so the samples ignore it")),
        "{:?}",
        n
    );
    assert_eq!(scaffold(dir, &["--op", "get:/jobs/{id}"]), 0);
    let stub = read_json(dir, "tests/fixtures/mappings/get_job.json");
    assert!(stub["response"]["jsonBody"]["status"]["error"].is_object());
    assert!(!dir.join("tests/cases/get_job_failure.graphql").exists());
    assert!(unit_entry(dir, "Query.widget_co_getJob")["expect"]
        .get("problems")
        .is_none());
}

#[test]
fn an_operation_with_no_argument_to_vary_gets_no_failure_case_and_a_note() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    let n = notes(dir, &["--op", "get:/health"]);
    assert!(
        n.iter().any(|m| m.starts_with("no in-band failure case: its stub would match exactly the requests the success stub matches")),
        "{:?}",
        n
    );
    assert_eq!(scaffold(dir, &["--op", "get:/health"]), 0);
    assert!(!dir.join("tests/cases/health_failure.graphql").exists());
    // Its success still leaves the object out and declares the problem.
    let entry = unit_entry(dir, "Query.widget_co_health");
    assert_eq!(
        entry["expect"]["problems"],
        json!([{"contains_message": "Property .error not found", "path": "error"}])
    );
}

#[test]
fn status_failure_writes_the_in_band_case_for_an_operation_that_already_has_its_success() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &[]), 0);
    std::fs::remove_file(dir.join("tests/cases/get_job_failure.graphql")).unwrap();
    std::fs::remove_file(dir.join("tests/fixtures/mappings/get_job_failure.json")).unwrap();
    let before = read(dir, "tests/widget-co.connector.yaml");

    assert_eq!(
        scaffold(dir, &["--op", "get:/jobs/{id}", "--status", "failure"]),
        0
    );
    assert!(dir.join("tests/cases/get_job_failure.graphql").exists());
    assert_eq!(
        read(dir, "tests/widget-co.connector.yaml"),
        before,
        "the suite is untouched"
    );
    // Again: it exists now.
    assert_eq!(
        scaffold(dir, &["--op", "get:/jobs/{id}", "--status", "failure"]),
        2
    );
    // An http-status operation has none to write.
    assert_eq!(
        scaffold(dir, &["--op", "get:/plain/{id}", "--status", "failure"]),
        2
    );
}

/// Replaces the job entry's `expect.problems` and its body.
fn with_problems(dir: &Path, problems: &str, body: Option<Value>) {
    let text = read(dir, "tests/widget-co.connector.yaml");
    let start = text
        .find("      problems:\n")
        .expect("the scaffold declared a problem");
    let end = text[start..]
        .find("\n\n")
        .map(|e| start + e + 1)
        .unwrap_or(text.len());
    let mut text = format!("{}{}{}", &text[..start], problems, &text[end..]);
    if let Some(b) = body {
        let entry = unit_entry(dir, "Query.widget_co_getJob");
        let old = entry["apiResponseBody"]
            .as_str()
            .unwrap()
            .trim_end()
            .to_string();
        let old_indented = old.replace('\n', "\n      ");
        assert!(text.contains(&old_indented));
        text = text.replace(&old_indented, &graphos_factory_core::json::compact(&b));
    }
    std::fs::write(dir.join("tests/widget-co.connector.yaml"), text).unwrap();
}

#[test]
fn lint_refuses_a_declared_problem_the_model_does_not_justify() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &["--op", "get:/jobs/{id}"]), 0);
    let cases: [(&str, Option<Value>, &str); 5] = [
        (
            "      problems:\n        - message: \"Property .error not found in object\"\n          path: status.error\n",
            None,
            "by its exact `message`, which never matches",
        ),
        (
            "      problems:\n        - contains_message: \"not found\"\n",
            None,
            "with no `path`",
        ),
        (
            "      problems:\n        - contains_message: \"Property .state not found\"\n          path: status.state\n",
            None,
            "which is not the failure model's error object (`status.error`)",
        ),
        (
            "      problems:\n        - contains_message: \"Property .error not found\"\n          path: status.error\n",
            Some(json!({"id": "id-1", "status": {"state": "FAILED", "error": {"code": "X", "message": "m"}}})),
            "its apiResponseBody carries that object, so the problem is never raised",
        ),
        (
            "      problems:\n        - contains_message: \"Property .error not found\"\n          path: status.error\n",
            None,
            "",
        ),
    ];
    for (problems, body, expected) in cases {
        with_problems(dir, problems, body.clone());
        let found = lint_rule(dir, "unit-expected-problem");
        if expected.is_empty() {
            assert_eq!(found, Vec::<String>::new(), "{}", problems);
        } else {
            assert!(
                found.len() == 1 && found[0].contains(expected),
                "{} → {:?}",
                problems,
                found
            );
        }
        // Back to the scaffold's own entry for the next case.
        assert_eq!(scaffold(dir, &["--op", "get:/jobs/{id}", "--force"]), 0);
    }
}

#[test]
fn lint_refuses_a_declared_problem_on_an_operation_with_no_error_object_model() {
    let ws = workspace(JOB_FAILURE);
    let dir = ws.path();
    assert_eq!(scaffold(dir, &["--op", "get:/jobs/{id}"]), 0);
    // The same suite, with the job's model gone: http-status from the defaults.
    std::fs::write(
        dir.join(".factory/selection.yaml"),
        SELECTION.replace("{{JOB_FAILURE}}", ""),
    )
    .unwrap();
    let found = lint_rule(dir, "unit-expected-problem");
    assert!(
        found.len() == 1 && found[0].contains("has no confirmed error-object failure model"),
        "{:?}",
        found
    );
}
