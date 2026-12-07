//! The failure model (Phase 9e, ADR 0141): `defaults.failure` drafted by
//! `selection draft` and compared with the connectors by five lint rules
//! and `failure-case-missing`.

use serde_json::{json, Value};
use std::path::Path;

const WORKSPACE: &str = "contract_version: 1\nservice: widget_co\ndirectory: widget-co\ntype_prefix: Widget_Co\nfield_prefix: widget_co\nskill:\n  name: example\n  version: 0.1.0\nsource_kind: rest\nconnect_spec: v0.3\nfederation_version: \"2.12.0\"\nintake: spec\ncreated_at: 2026-09-08T00:00:00Z\ncontext_mode: generic\n";

/// `{{IS_SUCCESS}}` and `{{ERRORS}}` are the @source's arguments under test.
const SDL: &str = r#"extend schema
  @link(url: "https://specs.apollo.dev/federation/v2.12", import: ["@key", "@tag"])
  @link(url: "https://specs.apollo.dev/connect/v0.3", import: ["@source", "@connect"])

@source(
  name: "widget_co"
  http: { baseURL: "{{BASE_URL}}" }
  {{IS_SUCCESS}}
  {{ERRORS}}
)

type Widget_Co_Widget {
  id: ID
}

type Query {
  widget_co_listWidgets: [Widget_Co_Widget]
    @connect(source: "widget_co", http: { GET: "/widgets" }, selection: "$.widgets { id }")
}
"#;

const SELECTION: &str = "contract_version: 1\ndefaults:\n  fields: all\n  max_depth: 6\n{{FAILURE}}operations:\n  \"get:/widgets\":\n    include: true\n    response:\n      envelope: widgets\n      confirmed: true\n    graphql:\n      root: query\n      name: listWidgets\n";

const BODY_FLAG: &str = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    confirmed: true\n";
const HTTP_STATUS: &str = "  failure:\n    signal: http-status\n    confirmed: true\n";

const IS_SUCCESS: &str = "isSuccess: \"$($.ok ?? $status->eq(200))\"";
const ERRORS: &str = "errors: { message: \"$($.error ?? 'Widget Co request failed')\" }";

/// One operation whose success body pins `ok` to true and whose `default`
/// error pins it to false: the source's own statement of a body flag.
fn inventory(content_type: &str) -> Value {
    json!({
        "contract_version": 1,
        "api": {"title": "Widget Co", "base_urls": ["https://api.widgets.test"]},
        "operations": [{
            "key": "get:/widgets", "operation_id": "listWidgets", "method": "GET", "path": "/widgets",
            "semantics": "read", "provenance": "spec", "confidence": 1,
            "response": {"status": "200", "content_type": content_type, "shape_ref": "#/shapes/WidgetList"},
            "errors": [{"status": "default", "description": "Typical error response", "shape_ref": "#/shapes/Error"}],
            "support": "supported", "support_reason": null
        }],
        "shapes": {
            "OkTrue": {"type": "boolean", "enum": [true]},
            "OkFalse": {"type": "boolean", "enum": [false]},
            "WidgetList": {"type": "object", "required": ["ok", "widgets"], "properties": {
                "ok": {"$ref": "#/shapes/OkTrue"},
                "widgets": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"}}}}}},
            "Error": {"type": "object", "required": ["ok", "error"], "properties": {
                "ok": {"$ref": "#/shapes/OkFalse"}, "error": {"type": "string"}}}
        },
        "unresolved": []
    })
}

struct Ws {
    failure: &'static str,
    is_success: &'static str,
    errors: &'static str,
    content_type: &'static str,
    /// e2e stub bodies answered at 200, one case each.
    stubs: Vec<Value>,
}

impl Default for Ws {
    fn default() -> Self {
        Ws {
            failure: BODY_FLAG,
            is_success: IS_SUCCESS,
            errors: ERRORS,
            content_type: "application/json",
            stubs: vec![
                json!({"ok": true, "widgets": [{"id": "w1"}]}),
                json!({"ok": false, "error": "invalid_auth"}),
            ],
        }
    }
}

fn workspace(ws: Ws) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let w = |rel: &str, text: &str| {
        let f = dir.path().join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    };
    w(
        "widget-co.graphql",
        &SDL.replace("{{IS_SUCCESS}}", ws.is_success)
            .replace("{{ERRORS}}", ws.errors),
    );
    w(".factory/workspace.yaml", WORKSPACE);
    w(
        ".factory/selection.yaml",
        &SELECTION.replace("{{FAILURE}}", ws.failure),
    );
    w(
        ".factory/inventory.json",
        &graphos_factory_core::json::pretty(&inventory(ws.content_type)),
    );
    for (i, body) in ws.stubs.iter().enumerate() {
        w(
            &format!("tests/cases/list_{}.graphql", i),
            "query { widget_co_listWidgets { id } }\n",
        );
        w(
            &format!("tests/fixtures/mappings/list_{}.json", i),
            &json!({"request": {"method": "GET", "urlPath": "/widgets"},
                    "response": {"status": 200, "jsonBody": body}})
            .to_string(),
        );
    }
    dir
}

/// The failure-model findings, as `(rule, message)`.
fn findings(dir: &Path) -> Vec<(String, String)> {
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
    .filter(|f| f.rule.starts_with("failure-"))
    .map(|f| (f.rule, f.message))
    .collect()
}

fn rules(dir: &Path) -> Vec<String> {
    findings(dir).into_iter().map(|(r, _)| r).collect()
}

#[test]
fn a_model_applied_by_the_connectors_and_proven_by_a_case_is_clean() {
    let dir = workspace(Ws::default());
    assert_eq!(findings(dir.path()), vec![]);
}

#[test]
fn an_undeclared_model_names_the_flag_the_source_pins() {
    let dir = workspace(Ws {
        failure: "",
        ..Ws::default()
    });
    let f = findings(dir.path());
    let undeclared: Vec<&String> = f
        .iter()
        .filter(|(r, _)| r == "failure-model-undeclared")
        .map(|(_, m)| m)
        .collect();
    assert_eq!(undeclared.len(), 1, "{:?}", f);
    assert!(
        undeclared[0].contains("body-flag ok = true"),
        "{}",
        undeclared[0]
    );
}

#[test]
fn a_draft_model_is_still_undeclared() {
    let dir = workspace(Ws {
        failure: "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    confirmed: false\n",
        ..Ws::default()
    });
    assert!(rules(dir.path()).contains(&"failure-model-undeclared".to_string()));
}

/// The defect behind Slack's silent nulls: the body says the call failed
/// and nothing reads it.
#[test]
fn a_body_flag_no_is_success_reads_is_unapplied() {
    let dir = workspace(Ws {
        is_success: "",
        ..Ws::default()
    });
    assert!(rules(dir.path()).contains(&"failure-model-unapplied".to_string()));
    let other_path = workspace(Ws {
        is_success: "isSuccess: \"$($.success ?? true)\"",
        ..Ws::default()
    });
    assert!(rules(other_path.path()).contains(&"failure-model-unapplied".to_string()));
}

#[test]
fn an_http_status_model_under_an_is_success_is_unapplied() {
    let dir = workspace(Ws {
        failure: HTTP_STATUS,
        ..Ws::default()
    });
    let r = rules(dir.path());
    assert!(
        r.contains(&"failure-model-unapplied".to_string()),
        "{:?}",
        r
    );
}

/// An isSuccess that reads only `$status` agrees with http-status; one that
/// also reads the body, or reads `$` bare, does not.
#[test]
fn an_http_status_model_accepts_a_status_only_is_success() {
    let unapplied = |is_success: &'static str| {
        let dir = workspace(Ws {
            failure: HTTP_STATUS,
            is_success,
            ..Ws::default()
        });
        rules(dir.path()).contains(&"failure-model-unapplied".to_string())
    };
    assert!(!unapplied("isSuccess: \"$($status->eq(200))\""));
    assert!(!unapplied(
        "isSuccess: \"$($status->gte(200)->and($status->lt(300)))\""
    ));
    assert!(unapplied("isSuccess: \"$($status->eq(200)->and($.ok))\""));
    assert!(unapplied("isSuccess: \"$($->size->gt(0))\""));
    // A literal names no signal at all.
    assert!(unapplied("isSuccess: \"$(true)\""));
}

/// Slack's apps.manifest.validate: the workspace reads `ok`, one operation
/// fails by status. A @connect cannot unset the @source's isSuccess, so the
/// override is a status-only @connect isSuccess, and that is clean.
#[test]
fn an_http_status_override_under_a_body_source_is_clean_with_a_status_only_connect() {
    let dir = workspace(Ws::default());
    let sel = dir.path().join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&sel).unwrap().replace(
        "    graphql:\n      root: query",
        "    failure:\n      signal: http-status\n      confirmed: true\n    graphql:\n      root: query",
    );
    std::fs::write(&sel, text).unwrap();
    let r = rules(dir.path());
    assert!(
        r.contains(&"failure-model-unapplied".to_string()),
        "{:?}",
        r
    );

    let schema = dir.path().join("widget-co.graphql");
    let text = std::fs::read_to_string(&schema).unwrap().replace(
        "http: { GET: \"/widgets\" }, selection:",
        "http: { GET: \"/widgets\" }, isSuccess: \"$($status->eq(200))\", selection:",
    );
    std::fs::write(&schema, text).unwrap();
    let f = findings(dir.path());
    assert!(
        !f.iter().any(|(r, _)| r == "failure-model-unapplied"),
        "{:?}",
        f
    );
}

#[test]
fn a_declared_message_the_errors_block_does_not_read_is_unmapped() {
    let dir = workspace(Ws {
        errors: "errors: { message: \"$('Widget Co request failed')\" }",
        ..Ws::default()
    });
    assert!(rules(dir.path()).contains(&"failure-message-unmapped".to_string()));
}

/// The connector reads the body from `$->first…` (a body that is an array)
/// and from a bare operand of `$(…)` (`$(errorInfo.message ?? …)`); both
/// map the declared message.
#[test]
fn a_message_read_through_an_array_root_or_a_bare_operand_is_mapped() {
    let unmapped = |failure: &'static str, errors: &'static str| {
        let dir = workspace(Ws {
            failure,
            errors,
            ..Ws::default()
        });
        // The error body carries both paths, so each must be read.
        carry(dir.path(), &["message"]);
        let file = dir.path().join(".factory/inventory.json");
        let mut inv: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        inv["shapes"]["Error"]["properties"]["errorInfo"] =
            json!({"type": "object", "properties": {"message": {"type": "string"}}});
        std::fs::write(&file, graphos_factory_core::json::pretty(&inv)).unwrap();
        rules(dir.path()).contains(&"failure-message-unmapped".to_string())
    };
    const ROOT_MESSAGE: &str = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: message\n    confirmed: true\n";
    const NESTED_MESSAGE: &str = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: errorInfo.message\n    confirmed: true\n";
    assert!(!unmapped(
        ROOT_MESSAGE,
        "errors: { message: \"$($->first.message ?? 'failed')\" }"
    ));
    assert!(!unmapped(
        NESTED_MESSAGE,
        "errors: { message: \"$(errorInfo.message ?? 'failed')\" }"
    ));
    assert!(!unmapped(
        NESTED_MESSAGE,
        "errors: { message: \"$($.errors->first.message ?? errorInfo.message ?? 'failed')\" }"
    ));
    // Still unmapped: a different path, a name inside a string or after a
    // method arrow, and a literal.
    assert!(unmapped(
        NESTED_MESSAGE,
        "errors: { message: \"$(errorInfo.code ?? 'failed')\" }"
    ));
    assert!(unmapped(
        NESTED_MESSAGE,
        "errors: { message: \"$('errorInfo.message')\" }"
    ));
    assert!(unmapped(
        ROOT_MESSAGE,
        "errors: { message: \"$($.detail->message)\" }"
    ));
    assert!(unmapped(
        ROOT_MESSAGE,
        "errors: { message: \"$(null ?? 'failed')\" }"
    ));
}

/// The source pins `ok`; a confirmed http-status contradicts it.
#[test]
fn a_model_the_source_contradicts_is_reported() {
    let dir = workspace(Ws {
        failure: HTTP_STATUS,
        is_success: "",
        ..Ws::default()
    });
    let r = rules(dir.path());
    assert!(
        r.contains(&"failure-model-spec-disagrees".to_string()),
        "{:?}",
        r
    );
    assert!(
        !r.contains(&"failure-model-unapplied".to_string()),
        "{:?}",
        r
    );
}

/// With no stub answering `ok: false`, nothing proves the failure maps to
/// an error, and the `default` status is open again.
#[test]
fn an_in_band_failure_case_proves_the_model_and_answers_default() {
    let dir = workspace(Ws {
        stubs: vec![json!({"ok": true, "widgets": [{"id": "w1"}]})],
        ..Ws::default()
    });
    let r = rules(dir.path());
    assert!(
        r.contains(&"failure-signal-untested".to_string()),
        "{:?}",
        r
    );
    assert!(r.contains(&"failure-case-missing".to_string()), "{:?}", r);
}

fn draft(dir: &Path, args: &[&str]) -> (i32, Value) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .arg("selection")
        .arg("draft")
        .arg(dir)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let report: Value =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{}: {}", e, stdout));
    (out.status.code().unwrap_or(-1), report)
}

#[test]
fn draft_proposes_the_flag_the_source_pins_and_never_replaces_a_confirmed_model() {
    let dir = workspace(Ws {
        failure: "",
        ..Ws::default()
    });
    let (code, report) = draft(dir.path(), &["--failure"]);
    assert_eq!(code, 0, "{}", report);
    assert_eq!(
        report["failure"]["model"],
        "body-flag ok = true, message error"
    );
    let text = std::fs::read_to_string(dir.path().join(".factory/selection.yaml")).unwrap();
    assert!(
        text.contains("  failure:   # drafted by")
            && text.contains(
                "    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    confirmed: false\n"
            ),
        "{}",
        text
    );
    // A draft is still undeclared until the user confirms it.
    assert!(rules(dir.path()).contains(&"failure-model-undeclared".to_string()));

    let confirmed = workspace(Ws::default());
    let (code, report) = draft(confirmed.path(), &["--failure", "--force"]);
    assert_eq!(code, 2, "{}", report);
    assert_eq!(report["failure"], Value::Null);
}

/// A source document with no body signal drafts the connector default, and
/// a selection with no `defaults:` gains one before `operations:`.
#[test]
fn draft_proposes_http_status_when_the_source_states_no_body_signal() {
    let dir = workspace(Ws {
        failure: "",
        ..Ws::default()
    });
    let mut inv = inventory("application/json");
    inv["operations"][0]["errors"] = json!([]);
    std::fs::write(
        dir.path().join(".factory/inventory.json"),
        graphos_factory_core::json::pretty(&inv),
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".factory/selection.yaml"),
        "contract_version: 1\noperations:\n  \"get:/widgets\":\n    include: true\n    graphql:\n      root: query\n      name: listWidgets\n",
    )
    .unwrap();
    let (code, report) = draft(dir.path(), &["--failure"]);
    assert_eq!(code, 0, "{}", report);
    // No error body documented: the message is the one the @source reads.
    assert_eq!(report["failure"]["model"], "http-status, message error");
    let text = std::fs::read_to_string(dir.path().join(".factory/selection.yaml")).unwrap();
    assert!(
        text.starts_with("contract_version: 1\ndefaults:\n  failure:"),
        "{}",
        text
    );
}

/// A source that answers a failure with a 200 documents it as the other
/// branch of a success/error union; the flag that branch pins the other way
/// is the source's own statement, with no separate error response.
#[test]
fn draft_reads_the_flag_from_a_success_error_union() {
    // The inventory comes from a document, as a workspace's does: an
    // OpenAPI 3.1 200 that is oneOf the success body and the error body,
    // told apart by a `const` flag, with no error response declared.
    let spec_dir = tempfile::tempdir().unwrap();
    let spec = spec_dir.path().join("openapi.json");
    std::fs::write(
        &spec,
        json!({
            "openapi": "3.1.0",
            "info": {"title": "Widget Co", "version": "1"},
            "servers": [{"url": "https://api.widgets.test"}],
            "paths": {"/widgets": {"get": {
                "operationId": "listWidgets",
                "responses": {"200": {"description": "The widgets, or an error",
                    "content": {"application/json": {"schema": {"oneOf": [
                        {"$ref": "#/components/schemas/WidgetList"},
                        {"$ref": "#/components/schemas/Error"}]}}}}}}}},
            "components": {"schemas": {
                "WidgetList": {"type": "object", "required": ["ok", "widgets"], "properties": {
                    "ok": {"type": "boolean", "const": true},
                    "widgets": {"type": "array", "items": {"type": "object",
                        "properties": {"id": {"type": "string"}}}}}},
                "Error": {"type": "object", "required": ["ok", "error"], "properties": {
                    "ok": {"type": "boolean", "const": false},
                    "error": {"type": "string"}}}}}
        })
        .to_string(),
    )
    .unwrap();
    let inv = graphos_factory_core::inputs::build_files(&[spec])
        .unwrap()
        .0
        .inventory;
    // The builder records the success branch as the payload, so the
    // failure body is the union's other branch.
    let response = &inv["operations"][0]["response"];
    assert_eq!(
        response["referenced_shape"],
        json!("#/shapes/WidgetList"),
        "{}",
        response
    );
    assert_eq!(inv["operations"][0]["errors"], json!([]));

    let dir = workspace(Ws {
        failure: "",
        errors: "",
        ..Ws::default()
    });
    std::fs::write(
        dir.path().join(".factory/inventory.json"),
        graphos_factory_core::json::pretty(&inv),
    )
    .unwrap();
    let (code, report) = draft(dir.path(), &["--failure"]);
    assert_eq!(code, 0, "{}", report);
    assert_eq!(
        report["failure"]["model"],
        "body-flag ok = true, message error"
    );
    // Lint reads the same statement: the hint names the flag.
    let undeclared = workspace(Ws {
        failure: "",
        ..Ws::default()
    });
    std::fs::write(
        undeclared.path().join(".factory/inventory.json"),
        graphos_factory_core::json::pretty(&inv),
    )
    .unwrap();
    assert!(findings(undeclared.path())
        .iter()
        .any(|(r, m)| r == "failure-model-undeclared" && m.contains("pins `ok` to true")));
}

/// A failure body requiring two free strings does not say which is the
/// message; the draft then proposes the paths the @source errors block
/// already reads, in its order, as a list.
#[test]
fn draft_proposes_the_sources_message_paths_when_the_document_does_not_settle_it() {
    let dir = workspace(Ws {
        failure: "",
        errors: "errors: { message: \"$($.detail ?? $.errors->first.message ?? 'Widget Co request failed')\" }",
        ..Ws::default()
    });
    let mut inv = inventory("application/json");
    inv["shapes"]["Error"]["required"] = json!(["ok", "error", "detail"]);
    inv["shapes"]["Error"]["properties"]["detail"] = json!({"type": "string"});
    std::fs::write(
        dir.path().join(".factory/inventory.json"),
        graphos_factory_core::json::pretty(&inv),
    )
    .unwrap();
    let (code, report) = draft(dir.path(), &["--failure"]);
    assert_eq!(code, 0, "{}", report);
    assert_eq!(
        report["failure"]["model"],
        "body-flag ok = true, message detail ?? errors[].message"
    );
    let text = std::fs::read_to_string(dir.path().join(".factory/selection.yaml")).unwrap();
    assert!(
        text.contains("    message:\n      - detail\n      - errors[].message\n"),
        "{}",
        text
    );
}

#[test]
fn two_kind_flags_are_a_usage_error() {
    let dir = workspace(Ws::default());
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .args(["selection", "draft"])
        .arg(dir.path())
        .args(["--failure", "--links"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
}

/// Rewrites the workspace's one operation key and inventory path (keeps
/// the selection's entry under the new key).
fn rekey(dir: &Path, key: &str, path: &str) {
    let sel = dir.join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&sel).unwrap();
    std::fs::write(
        &sel,
        text.replace("\"get:/widgets\"", &format!("\"{}\"", key)),
    )
    .unwrap();
    let inv_path = dir.join(".factory/inventory.json");
    let mut inv: Value =
        serde_json::from_str(&std::fs::read_to_string(&inv_path).unwrap()).unwrap();
    inv["operations"][0]["key"] = json!(key);
    inv["operations"][0]["path"] = json!(path);
    std::fs::write(&inv_path, graphos_factory_core::json::pretty(&inv)).unwrap();
}

/// An operation the inventory keys by a query pair (one endpoint, an
/// `operation=` parameter choosing what it does) is proven by a stub that
/// demands the pair, as `queryParameters` or in `url`; a stub that does not
/// demand it answers some other operation.
#[test]
fn a_query_keyed_operation_is_proven_by_a_stub_that_demands_the_pair() {
    let stub = |request: Value| {
        let dir = workspace(Ws::default());
        rekey(dir.path(), "get:/widgets?kind=all", "/widgets?kind=all");
        std::fs::write(
            dir.path().join("tests/fixtures/mappings/list_1.json"),
            json!({"request": request,
                   "response": {"status": 200, "jsonBody": {"ok": false, "error": "invalid_auth"}}})
            .to_string(),
        )
        .unwrap();
        rules(dir.path()).contains(&"failure-signal-untested".to_string())
    };
    assert!(!stub(json!({"method": "GET", "urlPath": "/widgets",
                         "queryParameters": {"kind": {"equalTo": "all"}}})));
    assert!(!stub(json!({"method": "GET", "url": "/widgets?kind=all"})));
    assert!(stub(json!({"method": "GET", "urlPath": "/widgets"})));
    assert!(stub(json!({"method": "GET", "urlPath": "/widgets",
                        "queryParameters": {"kind": {"equalTo": "some"}}})));
}

/// The @connect's `source:` is its argument, not text that looks like one
/// in an argument's description or an argument named `source`.
#[test]
fn the_connect_source_is_not_read_from_a_description_or_an_argument() {
    for field in [
        "widget_co_listWidgets(\n    \"\"\"The type of the source: \"index\", \"files\".\"\"\"\n    kind: String\n  ): [Widget_Co_Widget]",
        "widget_co_listWidgets(source: String): [Widget_Co_Widget]",
    ] {
        let dir = workspace(Ws::default());
        let f = dir.path().join("widget-co.graphql");
        let text = std::fs::read_to_string(&f).unwrap();
        std::fs::write(
            &f,
            text.replace("widget_co_listWidgets: [Widget_Co_Widget]", field),
        )
        .unwrap();
        assert_eq!(findings(dir.path()), vec![], "{}", field);
    }
}

/// An errors block reads a failed call's body. Under a body model that is
/// the success shape, so a path it reads there is consumed; under
/// http-status it is the error response, and a success field of the same
/// name is not.
#[test]
fn an_errors_read_consumes_a_success_field_only_under_a_body_model() {
    let class = |failure: &'static str| {
        let dir = workspace(Ws {
            failure,
            errors: "errors: { message: \"$($.message ?? 'Widget Co request failed')\" }",
            ..Ws::default()
        });
        let inv_path = dir.path().join(".factory/inventory.json");
        let mut inv: Value =
            serde_json::from_str(&std::fs::read_to_string(&inv_path).unwrap()).unwrap();
        inv["shapes"]["WidgetList"]["properties"]["message"] = json!({"type": "string"});
        std::fs::write(&inv_path, graphos_factory_core::json::pretty(&inv)).unwrap();
        let report = graphos_factory_core::obligations::build(dir.path(), "get:/widgets").unwrap();
        let row = report
            .response
            .iter()
            .find(|r| r.path == "message")
            .unwrap_or_else(|| {
                panic!(
                    "{:?}",
                    report.response.iter().map(|r| &r.path).collect::<Vec<_>>()
                )
            });
        format!("{:?}", row.class)
    };
    assert_eq!(class(BODY_FLAG), "Consumed");
    assert_eq!(class(HTTP_STATUS), "Unaccounted");
}

/// The recipes schema-authoring.md shows are what the generator prints:
/// each row's model, rendered, is the row's `isSuccess`.
#[test]
fn the_documented_recipes_are_the_generators_output() {
    let doc = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../graphos-factory-core/references/schema-authoring.md"),
    )
    .unwrap();
    let mut rows = 0;
    for line in doc.lines() {
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if !line.starts_with("| `") || cells.len() != 4 || !cells[3].contains("isSuccess: \"") {
            continue;
        }
        let signal = cells[0].trim_matches('`');
        let mut model = json!({"signal": signal});
        for pair in cells[2].split("`, `") {
            let pair = pair.trim_matches('`');
            if let Some((k, v)) = pair.split_once(": ") {
                model[k] = serde_yaml_value(v);
            }
        }
        let printed = cells[3];
        let expr = &printed[printed.find("isSuccess: \"").unwrap() + 12..];
        let expr = &expr[..expr.rfind("\"`").unwrap()];
        let m = graphos_factory_core::failure_model::Model::from_value(&model).unwrap();
        assert_eq!(
            m.is_success(signal == "http-status", None).as_deref(),
            Some(expr),
            "{}",
            line
        );
        rows += 1;
    }
    assert_eq!(rows, 6, "the table lost a row");
}

fn serde_yaml_value(v: &str) -> Value {
    graphos_factory_core::yaml::parse(&format!("v: {}\n", v)).unwrap()["v"].clone()
}

fn apply(dir: &Path) -> (i32, String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .args(["failure", "apply"])
        .arg(dir)
        .arg("--dry-run")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// `failure apply` prints the @source's arguments from the confirmed
/// model, an operation's own status-only override under it, and refuses a
/// draft and a message path that crosses a documented array.
#[test]
fn failure_apply_prints_what_a_confirmed_model_asks_for() {
    let dir = workspace(Ws::default());
    let (code, out, err) = apply(dir.path());
    assert_eq!(code, 0, "{}{}", out, err);
    assert!(out.contains("# @source(name: \"widget_co\")"), "{}", out);
    assert!(
        out.contains("  isSuccess: \"$($.ok->eq(true)->and($status->gte(200)->and($status->lt(300))) ?? $status->gte(200)->and($status->lt(300)))\""),
        "{}",
        out
    );
    assert!(
        out.contains("message: \"$($.error ?? 'Widget Co request failed')\""),
        "{}",
        out
    );

    // An operation of its own that fails by status, under the body flag.
    let sel = dir.path().join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&sel).unwrap();
    std::fs::write(
        &sel,
        text.replace(
            "    graphql:\n      root: query\n",
            "    failure:\n      signal: http-status\n      confirmed: true\n    graphql:\n      root: query\n",
        ),
    )
    .unwrap();
    let (code, out, _) = apply(dir.path());
    assert_eq!(code, 0);
    assert!(
        out.contains("# the Query.widget_co_listWidgets @connect (get:/widgets)")
            && out.contains("  isSuccess: \"$($status->gte(200)->and($status->lt(300)))\""),
        "{}",
        out
    );

    let draft = workspace(Ws {
        failure: "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    confirmed: false\n",
        ..Ws::default()
    });
    let (code, out, err) = apply(draft.path());
    assert_eq!(code, 1);
    assert!(err.contains("`confirmed: false`"), "{}", err);
    // Refused means nothing printed: no @source arguments for a model
    // nobody agreed to, nor an operation's own, which depend on it.
    assert_eq!(out, "", "an unconfirmed default printed: {}", out);
    let sel = draft.path().join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&sel).unwrap();
    std::fs::write(
        &sel,
        text.replace(
            "    graphql:\n      root: query\n",
            "    failure:\n      signal: http-status\n      confirmed: true\n    graphql:\n      root: query\n",
        ),
    )
    .unwrap();
    let (code, out, _) = apply(draft.path());
    assert_eq!(code, 1);
    assert_eq!(
        out, "",
        "an operation printed under an unconfirmed default: {}",
        out
    );
    let json_out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .args(["failure", "apply"])
        .arg(draft.path())
        .args(["--dry-run", "--json"])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(1));
    let out = String::from_utf8_lossy(&json_out.stdout).to_string();
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["printed"], json!([]), "{}", out);

    // `errors.message` over a documented `errors: [{message}]`.
    let listed = workspace(Ws {
        failure: "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: errors.message\n    confirmed: true\n",
        ..Ws::default()
    });
    let inv_path = listed.path().join(".factory/inventory.json");
    let mut inv: Value =
        serde_json::from_str(&std::fs::read_to_string(&inv_path).unwrap()).unwrap();
    inv["shapes"]["Error"]["properties"]["errors"] = json!({"type": "array",
        "items": {"type": "object", "properties": {"message": {"type": "string"}}}});
    std::fs::write(&inv_path, graphos_factory_core::json::pretty(&inv)).unwrap();
    let (code, out, err) = apply(listed.path());
    assert_eq!(code, 1);
    assert_eq!(out, "", "nothing that reads the path is printed");
    assert!(err.contains("write `errors[].message`"), "{}", err);
}

/// A model's code list and extensions: `failure apply` prints them, an
/// operation whose own model differs only in its extensions gets its own
/// block, lint asks for every path a body of the operation carries, and a
/// reserved extension name is refused by `failure apply` and the contract.
#[test]
fn a_code_list_and_extensions_are_printed_mapped_and_named_safely() {
    const RICH: &str = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    code: [error_code, code]\n    extensions:\n      requestId: request_id\n    confirmed: true\n";
    let dir = workspace(Ws {
        failure: RICH,
        ..Ws::default()
    });
    carry(dir.path(), &["error_code", "code", "request_id"]);
    let (code, out, err) = apply(dir.path());
    assert_eq!(code, 0, "{}{}", out, err);
    assert!(
        out.contains("    vendorCode: $($.error_code ?? $.code)\n    requestId: $.request_id\n    httpStatus: $status\n"),
        "{}",
        out
    );

    // The fixture's block reads only `$.error`: the code paths and the
    // extension are each reported.
    let unmapped: Vec<String> = findings(dir.path())
        .into_iter()
        .filter(|(r, _)| r == "failure-message-unmapped")
        .map(|(_, m)| m)
        .collect();
    assert_eq!(unmapped.len(), 3, "{:?}", unmapped);
    for part in [
        "code `error_code`",
        "code `code`",
        "extension requestId `request_id`",
    ] {
        assert!(
            unmapped.iter().any(|m| m.contains(part)),
            "{} in {:?}",
            part,
            unmapped
        );
    }

    // Pasting the printed block maps them all.
    let block = out[out.find("errors: {").unwrap()..].trim_end().to_string();
    let schema = dir.path().join("widget-co.graphql");
    let sdl = std::fs::read_to_string(&schema).unwrap();
    std::fs::write(&schema, sdl.replace(ERRORS, &block)).unwrap();
    assert_eq!(
        rules(dir.path())
            .into_iter()
            .filter(|r| r == "failure-message-unmapped")
            .count(),
        0
    );

    // An operation whose own model adds an extension gets its own block.
    let sel = dir.path().join(".factory/selection.yaml");
    let text = std::fs::read_to_string(&sel).unwrap();
    let own = RICH
        .replace(
            "      requestId: request_id\n",
            "      requestId: request_id\n      traceId: trace_id\n",
        )
        .replace("\n  ", "\n    ");
    std::fs::write(
        &sel,
        text.replace(
            "    graphql:\n      root: query\n",
            &format!("  {}    graphql:\n      root: query\n", own),
        ),
    )
    .unwrap();
    let (code, out, err) = apply(dir.path());
    assert_eq!(code, 0, "{}{}", out, err);
    let connect = &out[out
        .find("# the Query.widget_co_listWidgets @connect")
        .expect(&out)..];
    assert!(connect.contains("    traceId: $.trace_id\n"), "{}", connect);

    // An excluded operation's model is not applied, so its names do not
    // block the rest.
    let text = std::fs::read_to_string(&sel).unwrap();
    std::fs::write(
        &sel,
        format!(
            "{}  \"get:/gadgets\":\n    include: false\n    failure:\n      signal: http-status\n      extensions:\n        code: request_id\n      confirmed: true\n",
            text
        ),
    )
    .unwrap();
    let (code, out, err) = apply(dir.path());
    assert_eq!(code, 0, "{}{}", out, err);

    // A reserved name is refused, and nothing is printed.
    let reserved = workspace(Ws {
        failure: &*Box::leak(
            RICH.replace("requestId: request_id", "vendorCode: request_id")
                .into_boxed_str(),
        ),
        ..Ws::default()
    });
    let (code, out, err) = apply(reserved.path());
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert!(
        err.contains("extension `vendorCode` is not allowed"),
        "{}",
        err
    );
    let contract = graphos_factory_core::lint::lint_workspace(
        reserved.path(),
        &graphos_factory_core::lint::LintOptions {
            schemas_dir: None,
            skip_evidence: true,
            target: &graphos_factory_core::target::BARE,
        },
    )
    .findings;
    assert!(
        contract.iter().any(|f| f.severity == "error"
            && f.message.contains("vendorCode")
            && f.message.contains("not an allowed property name")),
        "{:?}",
        contract
            .iter()
            .map(|f| (&f.rule, &f.message))
            .collect::<Vec<_>>()
    );
}

const ERROR_OBJECT: &str =
    "  failure:\n    signal: error-object\n    path: error\n    confirmed: true\n";

/// An error object read with a method and no fallback is false on every
/// success; the generated form, and a hand-written guarded one, are not.
#[test]
fn an_unguarded_read_of_an_absent_signal_is_reported() {
    let unguarded = |is_success: &'static str| {
        let dir = workspace(Ws {
            failure: ERROR_OBJECT,
            is_success,
            stubs: vec![],
            ..Ws::default()
        });
        rules(dir.path()).contains(&"failure-path-unguarded".to_string())
    };
    assert!(unguarded("isSuccess: \"$($.error->eq(null))\""));
    assert!(unguarded("isSuccess: \"$($.error->size->eq(0))\""));
    assert!(!unguarded(
        "isSuccess: \"$($.error ?? [])->size->eq(0)->and($status->gte(200)->and($status->lt(300)))\""
    ));
    assert!(!unguarded(
        "isSuccess: \"$($.error ?? 0)->match([0, $status->eq(200)], [@, false])\""
    ));
    assert!(!unguarded("isSuccess: \"$($.error->eq(null) ?? true)\""));
}

/// Writes the case's snapshot: the field's data, or the router's error for
/// the field's root connector.
fn snapshot(dir: &Path, case: usize, failed: bool) {
    let body = if failed {
        json!({"data": null, "errors": [{"message": "failed", "path": ["widget_co_listWidgets"],
            "extensions": {"connector": {"coordinate": "widget_co:Query.widget_co_listWidgets[0]"}}}]})
    } else {
        json!({"data": {"widget_co_listWidgets": [{"id": "w1"}]}})
    };
    std::fs::write(
        dir.join(format!("tests/cases/list_{}.expected.json", case)),
        body.to_string(),
    )
    .unwrap();
}

/// The snapshot is the router's verdict: a success the model reads as one
/// must not come back as an error, and a failure must.
#[test]
fn a_snapshot_that_contradicts_the_model_is_an_error() {
    let verdicts = |success_failed: bool, failure_failed: bool| {
        let dir = workspace(Ws::default());
        snapshot(dir.path(), 0, success_failed);
        snapshot(dir.path(), 1, failure_failed);
        findings(dir.path())
            .into_iter()
            .filter(|(r, _)| r == "failure-verdict-mismatch")
            .map(|(_, m)| m)
            .collect::<Vec<_>>()
    };
    assert_eq!(verdicts(false, true), Vec::<String>::new());
    let wrong = verdicts(true, true);
    assert_eq!(wrong.len(), 1, "{:?}", wrong);
    assert!(wrong[0].starts_with("case list_0 "), "{}", wrong[0]);
    assert!(wrong[0].contains("reads as a success"), "{}", wrong[0]);
    let wrong = verdicts(false, false);
    assert_eq!(wrong.len(), 1, "{:?}", wrong);
    assert!(wrong[0].contains("reads as a failure"), "{}", wrong[0]);
    // A redacted error has no coordinate, only the field's path.
    let dir = workspace(Ws::default());
    snapshot(dir.path(), 0, false);
    std::fs::write(
        dir.path().join("tests/cases/list_1.expected.json"),
        json!({"data": null, "errors": [{"message": "Subgraph errors redacted",
            "path": ["widget_co_listWidgets"]}]})
        .to_string(),
    )
    .unwrap();
    assert!(!rules(dir.path()).contains(&"failure-verdict-mismatch".to_string()));
    // No snapshot, no verdict.
    let dir = workspace(Ws::default());
    assert!(!rules(dir.path()).contains(&"failure-verdict-mismatch".to_string()));
}

/// Every declared message path and the code must be read.
#[test]
fn each_declared_message_path_and_the_code_are_mapped() {
    let unmapped = |failure: &'static str| {
        let dir = workspace(Ws {
            failure,
            ..Ws::default()
        });
        carry(dir.path(), &["detail", "error_code"]);
        findings(dir.path())
            .into_iter()
            .filter(|(r, _)| r == "failure-message-unmapped")
            .map(|(_, m)| m)
            .collect::<Vec<_>>()
    };
    let two = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: [error, detail]\n    confirmed: true\n";
    let found = unmapped(two);
    assert_eq!(found.len(), 1, "{:?}", found);
    assert!(found[0].contains("message `detail`"), "{}", found[0]);
    let code = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    code: error\n    confirmed: true\n";
    assert_eq!(
        unmapped(code),
        Vec::<String>::new(),
        "the message reads `error`"
    );
    let other = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    code: error_code\n    confirmed: true\n";
    let found = unmapped(other);
    assert_eq!(found.len(), 1, "{:?}", found);
    assert!(found[0].contains("code `error_code`"), "{}", found[0]);
}

/// Give the documented error body these extra string properties.
fn carry(dir: &Path, props: &[&str]) {
    let file = dir.join(".factory/inventory.json");
    let mut inv: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    for p in props {
        inv["shapes"]["Error"]["properties"][*p] = json!({"type": "string"});
    }
    std::fs::write(&file, graphos_factory_core::json::pretty(&inv)).unwrap();
}

/// A message list serves every operation its model governs, and one
/// operation's failure may carry only some of the paths: a path that no
/// documented body of the operation carries (neither the error body nor,
/// under a body model, the success body) need not be read. One a body
/// carries still must.
#[test]
fn a_declared_path_no_body_of_the_operation_carries_need_not_be_mapped() {
    let two = "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: [error, detail]\n    code: error_code\n    confirmed: true\n";
    let dir = workspace(Ws {
        failure: two,
        ..Ws::default()
    });
    assert_eq!(findings(dir.path()), Vec::new());
    carry(dir.path(), &["detail"]);
    let found = rules(dir.path());
    assert_eq!(found, vec!["failure-message-unmapped".to_string()]);
}

/// An `extensions` selection reads the body as `selection` does: a bare
/// path after an alias, or a bare field, maps the code. One inside a
/// string, a subselection or after a method arrow does not.
#[test]
fn a_code_read_as_a_bare_path_in_extensions_is_mapped() {
    let unmapped = |errors: &'static str| {
        let dir = workspace(Ws {
            failure: "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    code: errorInfo.code\n    confirmed: true\n",
            errors,
            ..Ws::default()
        });
        let file = dir.path().join(".factory/inventory.json");
        let mut inv: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        inv["shapes"]["Error"]["properties"]["errorInfo"] =
            json!({"type": "object", "properties": {"code": {"type": "string"}}});
        inv["shapes"]["Error"]["properties"]["code"] = json!({"type": "string"});
        std::fs::write(&file, graphos_factory_core::json::pretty(&inv)).unwrap();
        rules(dir.path()).contains(&"failure-message-unmapped".to_string())
    };
    assert!(!unmapped(
        "errors: { message: \"$($.error)\" extensions: \"\"\"\n    vendor: errorInfo.code\n    requestId: errorInfo.requestId\n    \"\"\" }"
    ));
    assert!(!unmapped(
        "errors: { message: \"$($.error)\" extensions: \"vendor: $(errorInfo.code ?? 'none')\" }"
    ));
    assert!(unmapped(
        "errors: { message: \"$($.error)\" extensions: \"vendor: $('errorInfo.code')\" }"
    ));
    assert!(unmapped(
        "errors: { message: \"$($.error)\" extensions: \"info: { errorInfo.code }\" }"
    ));
    assert!(unmapped(
        "errors: { message: \"$($.error)\" extensions: \"vendor: $.detail->errorInfo.code\" }"
    ));
}

/// `failure apply`'s isSuccess for a partial answer applies the signal
/// inside `->match([…], […])`: a list and a method's arguments do not
/// rebind `$`, so the model is read and applied.
#[test]
fn the_generators_partial_is_success_applies_the_model() {
    for (failure, model) in [
        (
            BODY_FLAG,
            json!({"signal": "body-flag", "path": "ok", "success": true, "message": "error"}),
        ),
        (
            "  failure:\n    signal: error-object\n    path: error\n    message: error\n    confirmed: true\n",
            json!({"signal": "error-object", "path": "error", "message": "error"}),
        ),
    ] {
        let model = graphos_factory_core::failure_model::Model::from_value(&model).unwrap();
        let expr = model
            .is_success(false, Some(&["widgets".to_string()]))
            .unwrap();
        assert!(expr.contains("->match(["), "{}", expr);
        let is_success: &'static str =
            Box::leak(format!("isSuccess: \"{}\"", expr).into_boxed_str());
        let dir = workspace(Ws {
            failure,
            is_success,
            ..Ws::default()
        });
        let found = rules(dir.path());
        assert!(
            !found.iter().any(|r| r == "failure-model-unapplied"
                || r == "failure-path-unguarded"),
            "{}: {:?}",
            expr,
            found
        );
    }
}

/// The connector selects `$.widgets { id }`, so a failure signal beside a
/// non-null `widgets` is a partial answer: `failure apply` gives the
/// operation its own isSuccess, and the verdict rule expects data, unless
/// the model says `partial: false`.
#[test]
fn a_failure_beside_the_payload_is_a_partial_answer() {
    let partial_stub = json!({"ok": false, "error": "rate_limited", "widgets": [{"id": "w1"}]});
    let dir = workspace(Ws {
        stubs: vec![partial_stub.clone()],
        ..Ws::default()
    });
    let (code, out, err) = apply(dir.path());
    assert_eq!(code, 0, "{}", err);
    assert!(
        out.contains("# the Query.widget_co_listWidgets @connect (get:/widgets)")
            && out.contains("partial answers at widgets")
            && out.contains("  isSuccess: \"$($.widgets ?? 0)->match([0, $($.ok->eq(true)"),
        "{}",
        out
    );
    snapshot(dir.path(), 0, false);
    assert!(!rules(dir.path()).contains(&"failure-verdict-mismatch".to_string()));
    snapshot(dir.path(), 0, true);
    assert!(rules(dir.path()).contains(&"failure-verdict-mismatch".to_string()));

    let off = workspace(Ws {
        failure: "  failure:\n    signal: body-flag\n    path: ok\n    success: true\n    message: error\n    partial: false\n    confirmed: true\n",
        stubs: vec![partial_stub],
        ..Ws::default()
    });
    let (_, out, _) = apply(off.path());
    assert!(!out.contains("@connect"), "{}", out);
    snapshot(off.path(), 0, true);
    assert!(!rules(off.path()).contains(&"failure-verdict-mismatch".to_string()));
}

/// A root connector no inventory operation serves has no selection entry,
/// so no failure rule reads it and no `failure:` can be declared for it;
/// the warning names it and the supplement that would make it selectable.
#[test]
fn a_connector_no_inventory_operation_serves_is_reported() {
    let dir = workspace(Ws::default());
    assert!(!rules(dir.path()).contains(&"failure-connector-unbacked".to_string()));
    let schema = dir.path().join("widget-co.graphql");
    let sdl = std::fs::read_to_string(&schema).unwrap().replace(
        "type Query {\n",
        "type Query {\n  widget_co_search: [Widget_Co_Widget]\n    @connect(source: \"widget_co\", http: { GET: \"/v1/search\" }, selection: \"id\")\n",
    );
    std::fs::write(&schema, sdl).unwrap();
    let found = findings(dir.path());
    let hit = found
        .iter()
        .find(|(r, _)| r == "failure-connector-unbacked")
        .unwrap_or_else(|| panic!("{:?}", found));
    assert!(
        hit.1.contains("Query.widget_co_search (GET /v1/search)") && hit.1.contains("supplement"),
        "{}",
        hit.1
    );
    // Only under a confirmed model: a draft is failure-model-undeclared's.
    std::fs::write(
        dir.path().join(".factory/selection.yaml"),
        SELECTION.replace(
            "{{FAILURE}}",
            &BODY_FLAG.replace("confirmed: true", "confirmed: false"),
        ),
    )
    .unwrap();
    assert!(!rules(dir.path()).contains(&"failure-connector-unbacked".to_string()));
}

/// A connector whose method and path the parser cannot read is not
/// reported unbacked: nothing shows that no operation serves it. A block
/// string reads as an empty path; a computed URI reads as no method at all.
#[test]
fn an_unreadable_connector_is_not_reported_unbacked() {
    for http in [
        "http: { GET: \"\"\"/v1/search\"\"\" }",
        "http: { GET: $config.searchUrl }",
    ] {
        let dir = workspace(Ws::default());
        let schema = dir.path().join("widget-co.graphql");
        let sdl = std::fs::read_to_string(&schema).unwrap().replace(
            "type Query {\n",
            &format!(
                "type Query {{\n  widget_co_search: [Widget_Co_Widget]\n    @connect(source: \"widget_co\", {}, selection: \"id\")\n",
                http
            ),
        );
        std::fs::write(&schema, sdl).unwrap();
        let found = findings(dir.path());
        assert!(
            !found.iter().any(|(r, _)| r == "failure-connector-unbacked"),
            "{}: {:?}",
            http,
            found
        );
    }
}
