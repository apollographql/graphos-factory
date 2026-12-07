//! The builder's output version (ADR 0152). Every inventory records the
//! `builder` that made it; a workspace whose inventory an older builder made
//! is rebuilt on its own before any input changes. That only works if the
//! number moves whenever the output does, so this test fingerprints fresh
//! builds of a fixed corpus and holds the fingerprint to `BUILDER`.

use graphos_factory_core::openapi::BUILDER;
use serde_json::Value;
use sha2::Digest;
use std::path::{Path, PathBuf};

const RECORD: &str = "tests/fixtures/inventory-builder.fingerprint";

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Fresh builds of the corpus, `builder` removed so the number itself is
/// not part of what it versions.
fn corpus() -> Vec<Value> {
    let root = manifest().join("../..");
    let mut builds = vec![
        graphos_factory_core::inputs::build_workspace(&root.join("pilots/graphos/gitea"), None)
            .unwrap()
            .0
            .inventory,
    ];
    for doc in [
        "tests/fixtures/media-union/openapi.json",
        "tests/fixtures/petstore-batch/petstore-batch.yaml",
        "tests/fixtures/builder-31-union/openapi.json",
    ] {
        builds.push(
            graphos_factory_core::inputs::build_files(&[manifest().join(doc)])
                .unwrap()
                .0
                .inventory,
        );
    }
    for b in &mut builds {
        b.as_object_mut().unwrap().remove("builder");
    }
    builds
}

fn fingerprint() -> String {
    let mut hasher = sha2::Sha256::new();
    for b in corpus() {
        hasher.update(graphos_factory_core::json::pretty(&b).as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

#[test]
fn the_builder_number_moves_whenever_the_builders_output_does() {
    let now = fingerprint();
    let expected = format!("builder {}\nsha256 {}\n", BUILDER, now);
    let recorded = std::fs::read_to_string(manifest().join(RECORD)).unwrap_or_default();
    let recorded_builder = recorded
        .lines()
        .find_map(|l| l.strip_prefix("builder "))
        .and_then(|n| n.trim().parse::<u64>().ok());
    if recorded == expected {
        return;
    }
    if recorded_builder == Some(BUILDER) {
        panic!(
            "the builder's output changed but BUILDER is still {}: bump graphos_factory_core::openapi::BUILDER, so every workspace rebuilds its inventory on its own before its next patch, then write this to {}:\n{}",
            BUILDER, RECORD, expected
        );
    }
    panic!(
        "BUILDER is {} but {} records {:?}: write this to it:\n{}",
        BUILDER, RECORD, recorded_builder, expected
    );
}

/// A build records the builder; the record is what lint and the gates read.
#[test]
fn a_build_records_its_builder() {
    let built = graphos_factory_core::inputs::build_files(&[
        manifest().join("tests/fixtures/media-union/openapi.json")
    ])
    .unwrap()
    .0
    .inventory;
    assert_eq!(built["builder"], Value::from(BUILDER));
}

fn stale_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let src = manifest().join("../../pilots/graphos/gitea");
    copy_dir(&src, dir.path());
    let inv_path = dir.path().join(".factory/inventory.json");
    let mut inv: Value =
        serde_json::from_str(&std::fs::read_to_string(&inv_path).unwrap()).unwrap();
    inv.as_object_mut().unwrap().remove("builder");
    std::fs::write(&inv_path, graphos_factory_core::json::pretty(&inv)).unwrap();
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn bare(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// An inventory with no `builder` (or an older one) is stale: lint says to
/// rebuild it on its own, the commands that change an input refuse, and the
/// catch-up rebuild says what it carries and clears both.
#[test]
fn a_stale_inventory_is_rebuilt_on_its_own_first() {
    let dir = stale_workspace();
    let d = dir.path();
    let lint = |d: &Path| {
        graphos_factory_core::lint::lint_workspace(
            d,
            &graphos_factory_core::lint::LintOptions {
                schemas_dir: None,
                skip_evidence: true,
                target: &graphos_factory_core::target::BARE,
            },
        )
        .findings
        .into_iter()
        .map(|f| (f.rule, f.message))
        .collect::<Vec<_>>()
    };
    let found = lint(d);
    let stale = found
        .iter()
        .find(|(r, _)| r == "inventory-builder-stale")
        .unwrap_or_else(|| panic!("{:?}", found));
    assert!(
        stale.1.contains("rebuild it first, on its own"),
        "{}",
        stale.1
    );
    assert!(!found.iter().any(|(r, _)| r == "inventory-not-rebuildable"));

    let spec = graphos_factory_core::sources::read_sources_lock(d)
        .unwrap()
        .unwrap();
    let rel = graphos_factory_core::sources::document_entries(&spec)[0]
        .path
        .clone();
    let (code, stderr) = bare(d, &["codify", ".", "--source", &rel, "--reason", "r"]);
    assert_eq!(code, 2, "{}", stderr);
    assert!(
        stderr.contains("refused") && stderr.contains("is already edited and not yet recorded"),
        "{}",
        stderr
    );

    let (code, stderr) = bare(d, &["inventory", "build", ".", "--force"]);
    assert_eq!(code, 0, "{}", stderr);
    assert!(stderr.contains("builder (unrecorded) -> "), "{}", stderr);
    assert!(!lint(d).iter().any(|(r, _)| r == "inventory-builder-stale"));
}

/// The corpus holds an OpenAPI 3.1 success/error union with a `const` flag:
/// a builder change to how such a response resolves must move the
/// fingerprint, or nothing would ask for the bump.
#[test]
fn the_corpus_reaches_a_31_const_flagged_union() {
    let built = graphos_factory_core::inputs::build_files(&[
        manifest().join("tests/fixtures/builder-31-union/openapi.json")
    ])
    .unwrap()
    .0
    .inventory;
    let op = &built["operations"][0];
    assert_eq!(op["key"], "post:/candidate.info", "{}", op);
    let shapes = built["shapes"].as_object().unwrap();
    assert!(
        shapes.keys().any(|k| k.contains("ErrorResponse")),
        "{:?}",
        shapes.keys().collect::<Vec<_>>()
    );
}

/// The stale workspace with one operation no input declares, as a hand
/// adds one: a copy of the first, at its own key and path.
fn stale_workspace_with_a_hand_added_operation() -> (tempfile::TempDir, String) {
    let dir = stale_workspace();
    let inv_path = dir.path().join(".factory/inventory.json");
    let mut inv: Value =
        serde_json::from_str(&std::fs::read_to_string(&inv_path).unwrap()).unwrap();
    let ops = inv["operations"].as_array_mut().unwrap();
    let mut op = ops[0].clone();
    let key = "get:/hand/added".to_string();
    op["key"] = Value::from(key.as_str());
    op["path"] = Value::from("/hand/added");
    op["operation_id"] = Value::from("handAdded");
    op["provenance"] = Value::from("docs");
    op["parameters"] = Value::Array(vec![]);
    ops.push(op);
    std::fs::write(&inv_path, graphos_factory_core::json::pretty(&inv)).unwrap();
    (dir, key)
}

fn lint_findings(d: &Path) -> Vec<(String, String)> {
    graphos_factory_core::lint::lint_workspace(
        d,
        &graphos_factory_core::lint::LintOptions {
            schemas_dir: None,
            skip_evidence: true,
            target: &graphos_factory_core::target::BARE,
        },
    )
    .findings
    .into_iter()
    .map(|f| (f.rule, f.message))
    .collect()
}

fn operation_keys(d: &Path) -> Vec<String> {
    let inv: Value =
        serde_json::from_str(&std::fs::read_to_string(d.join(".factory/inventory.json")).unwrap())
            .unwrap();
    inv["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["key"].as_str().map(str::to_string))
        .collect()
}

/// A catch-up rebuild changes no input, so an operation it would drop was
/// written by hand. Lint names it beside the stale warning, the rebuild
/// refuses to drop it without `--force`, and `inventory supplement` (not
/// gated on the builder) moves it into an input, after which the rebuild
/// keeps it.
#[test]
fn a_catch_up_never_drops_a_hand_added_operation_in_silence() {
    let (dir, key) = stale_workspace_with_a_hand_added_operation();
    let d = dir.path();

    let found = lint_findings(d);
    assert!(
        found.iter().any(|(r, _)| r == "inventory-builder-stale"),
        "{:?}",
        found
    );
    let drop = found
        .iter()
        .find(|(r, _)| r == "inventory-not-rebuildable")
        .unwrap_or_else(|| panic!("{:?}", found));
    assert!(
        drop.1.contains(&key)
            && drop.1.contains("would drop")
            && drop.1.contains("inventory supplement"),
        "{}",
        drop.1
    );
    // Only the operations a rebuild drops: the builder's field changes
    // are the catch-up's own business.
    assert!(!drop.1.contains("by field"), "{}", drop.1);

    let (code, stderr) = bare(d, &["inventory", "build", "."]);
    assert_eq!(code, 3, "{}", stderr);
    assert!(
        stderr.contains("refused")
            && stderr.contains(&key)
            && stderr.contains("inventory supplement"),
        "{}",
        stderr
    );
    assert!(
        operation_keys(d).contains(&key),
        "the refusal wrote nothing"
    );

    let (code, stderr) = bare(
        d,
        &[
            "inventory",
            "supplement",
            ".",
            "--provenance",
            "docs",
            "--cite",
            "https://docs.example.com{path}",
        ],
    );
    assert!(code == 0 || code == 1, "exit {}: {}", code, stderr);
    assert!(!stderr.contains("refused"), "{}", stderr);

    let (code, stderr) = bare(d, &["inventory", "build", "."]);
    assert!(!stderr.contains("would drop"), "{}", stderr);
    // The builder removed from the file is a hand edit the lock has not
    // acknowledged; --force overwrites that, and the operation survives.
    if code == 3 {
        let (code, stderr) = bare(d, &["inventory", "build", ".", "--force"]);
        assert_eq!(code, 0, "{}", stderr);
    } else {
        assert_eq!(code, 0, "{}", stderr);
    }
    assert!(operation_keys(d).contains(&key), "{:?}", operation_keys(d));
    assert!(!lint_findings(d)
        .iter()
        .any(|(r, _)| r == "inventory-builder-stale"));
}

/// `--force` is the stated way to drop them.
#[test]
fn a_forced_catch_up_drops_what_no_input_declares() {
    let (dir, key) = stale_workspace_with_a_hand_added_operation();
    let d = dir.path();
    let (code, stderr) = bare(d, &["inventory", "build", ".", "--force"]);
    assert_eq!(code, 0, "{}", stderr);
    assert!(!operation_keys(d).contains(&key));
}

/// `sources refresh` refuses on a stale inventory, and `--dry-run` (of
/// refresh and of `codify --source`) is never refused: it writes nothing.
#[test]
fn refresh_refuses_on_a_stale_inventory_and_dry_runs_pass() {
    let dir = stale_workspace();
    let d = dir.path();
    let spec = graphos_factory_core::sources::read_sources_lock(d)
        .unwrap()
        .unwrap();
    let rel = graphos_factory_core::sources::document_entries(&spec)[0]
        .path
        .clone();
    let from = d.join("refreshed.json");
    std::fs::copy(d.join(&rel), &from).unwrap();
    let from = from.to_string_lossy().to_string();
    let refresh = [
        "sources", "refresh", ".", "--path", &rel, "--from", &from, "--reason", "r",
    ];

    let (code, stderr) = bare(d, &refresh);
    assert_eq!(code, 2, "{}", stderr);
    assert!(
        stderr.contains("sources: refused") && stderr.contains("rebuild it first"),
        "{}",
        stderr
    );

    let mut dry = refresh.to_vec();
    dry.push("--dry-run");
    let (_, stderr) = bare(d, &dry);
    assert!(!stderr.contains("refused"), "{}", stderr);

    let (_, stderr) = bare(
        d,
        &[
            "codify",
            ".",
            "--source",
            &rel,
            "--reason",
            "r",
            "--dry-run",
        ],
    );
    assert!(!stderr.contains("refused"), "{}", stderr);
}
