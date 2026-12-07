//! A resolved `omits` entry no offered row needs any more (ADR 0103):
//! `source-coverage` counts and lists it, `--check` does not fail on it, and
//! `lint` warns `stale-omit` naming the decision and the row. Each way an
//! entry goes stale — the row is now mapped, the row is now read by the
//! envelope, the source no longer offers the path, the inventory no longer
//! has the operation — has its own case, and each case has a control that
//! is not stale. The full set reads the deck-of-cards pilot, which is a
//! target's, and lives in that target's suite. This file keeps, on the
//! public gitea pilot, the control that an entry still in use is not stale
//! and one case for each way that needs no envelope: mapped, not offered,
//! no operation.

use crate::support::copy_dir;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn pilot(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../pilots/graphos")
        .join(name)
}

/// A scratch copy of a pilot, removed on drop.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(pilot_name: &str, tag: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!(
        "stale-omit-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    copy_dir(&pilot(pilot_name), &dir);
    Scratch(dir)
}

fn sf(args: &[&str]) -> (i32, String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphos-factory-bare"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Records a resolved decision carrying `omit` through the only writer, and
/// returns its id.
fn omit(ws: &Path, omit: &str) -> String {
    let (code, stdout, stderr) = sf(&[
        "decisions",
        "add",
        "--question",
        "What does this record decide?",
        ws.to_str().unwrap(),
        "--title",
        "Leave it out",
        "--resolved",
        "--decision",
        "Not exposed.",
        "--omit",
        omit,
    ]);
    assert_eq!(code, 0, "{}{}", stdout, stderr);
    // A pilot with a decisions.json gets a random id in its own file.
    stdout
        .trim()
        .strip_prefix("recorded ")
        .unwrap_or_else(|| panic!("{}", stdout))
        .to_string()
}

fn coverage_json(ws: &Path, op: &str) -> Value {
    let (code, stdout, stderr) = sf(&["source-coverage", ws.to_str().unwrap(), op, "--json"]);
    assert_eq!(code, 0, "{}", stderr);
    serde_json::from_str(&stdout).unwrap()
}

fn stale_findings(ws: &Path) -> Vec<String> {
    let (_, stdout, _) = sf(&["lint", ws.to_str().unwrap(), "--json", "--skip-evidence"]);
    let lint: Value = serde_json::from_str(&stdout).unwrap();
    lint["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["rule"] == "stale-omit")
        .map(|f| {
            assert_eq!(f["severity"], "warn", "{}", f);
            assert_eq!(f["file"], ".factory/decisions", "{}", f);
            f["message"].as_str().unwrap().to_string()
        })
        .collect()
}

/// An entry still in use is not stale: a row it alone accounts for, and a
/// parent path whose children are part mapped, part omitted.
#[test]
fn an_omit_still_in_use_is_not_stale() {
    let ws = scratch("gitea", "in-use");
    omit(
        &ws.0,
        "get:/repos/search|response|data[].allow_manual_merge|editorial",
    );
    omit(
        &ws.0,
        "get:/repos/search|response|data[].external_tracker|editorial",
    );
    let report = coverage_json(&ws.0, "get:/repos/search");
    assert_eq!(report["response"]["counts"]["omitted"], 5);
    assert!(report["response"].get("stale_omits").is_none());
    assert!(stale_findings(&ws.0).is_empty());

    // `data[]` covers mapped and unaccounted rows alike; the unaccounted
    // ones need it, so it is in use.
    let parent = scratch("gitea", "parent");
    omit(&parent.0, "get:/repos/search|response|data[]|editorial");
    let report = coverage_json(&parent.0, "get:/repos/search");
    assert_eq!(report["response"]["counts"]["unaccounted"], 0);
    assert!(report["response"].get("stale_omits").is_none());
    assert!(stale_findings(&parent.0).is_empty());
}

const SEARCH: &str = "get:/repos/search";

/// Three entries in one log, each stale a different way: a row the schema
/// now maps, a path the source does not offer, and an operation the
/// inventory does not have. `source-coverage` names each with its reason,
/// `--check` still passes, and lint warns once per entry.
#[test]
fn a_mapped_an_unoffered_and_an_unknown_operations_omit_are_stale() {
    let ws = scratch("gitea", "stale");
    // gitea's search leaves rows unaccounted, so `--check` fails before any
    // omit; a stale omit must not change that verdict.
    let check = |ws: &Path| {
        let (code, _, stderr) = sf(&["source-coverage", ws.to_str().unwrap(), SEARCH, "--check"]);
        (code, stderr)
    };
    let before = check(&ws.0);
    let mapped = omit(
        &ws.0,
        "get:/repos/search|response|data[].archived|editorial",
    );
    let gone = omit(
        &ws.0,
        "get:/repos/search|response|data[].no_such_field|editorial",
    );
    let retired = omit(&ws.0, "get:/repos/retired|response|data|editorial");

    let report = coverage_json(&ws.0, SEARCH);
    let response = &report["response"];
    assert_eq!(response["counts"]["omitted"], 0, "{}", response);
    assert_eq!(response["counts"]["stale_omit"], 2, "{}", response);
    let mut whys: Vec<(String, String, String)> = response["stale_omits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["decision"].as_str().unwrap().to_string(),
                s["path"].as_str().unwrap().to_string(),
                s["why"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    whys.sort();
    let mut expected = vec![
        (
            mapped.clone(),
            "data[].archived".to_string(),
            "mapped".to_string(),
        ),
        (
            gone.clone(),
            "data[].no_such_field".to_string(),
            "not-offered".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(whys, expected);

    // The operation the inventory lacks shows only workspace-wide.
    let (code, stdout, stderr) = sf(&["source-coverage", ws.0.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{}", stderr);
    let all: Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        all["stale_omits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["decision"] == retired.as_str() && s["why"] == "no-operation"),
        "{}",
        all["stale_omits"]
    );

    // Not part of the bar.
    assert_eq!(check(&ws.0), before);

    let found = stale_findings(&ws.0);
    assert_eq!(found.len(), 3, "{:?}", found);
    let named = |id: &str| {
        found
            .iter()
            .find(|m| m.starts_with(&format!("{} omits ", id)))
    };
    assert!(
        named(&mapped)
            .unwrap()
            .contains("but the schema now maps every path it covers"),
        "{:?}",
        found
    );
    assert!(named(&gone).is_some(), "{:?}", found);
    assert!(named(&retired).is_some(), "{:?}", found);
    for m in &found {
        assert!(m.contains("decisions supersede . --id "), "{}", m);
    }
}
