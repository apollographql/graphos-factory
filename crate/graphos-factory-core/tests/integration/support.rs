//! Helpers more than one test file needs.

use std::path::Path;

/// Copies a directory tree. A test that runs a layer on a pilot works on a
/// copy: the layers write into the workspace, the pilot is a committed
/// fixture its lock rehashes, and tests run in parallel. The copy must be
/// real, not linked: `.factory` custody refuses a symlink, and its writes
/// truncate in place, so a hard link would write through to the pilot.
pub fn copy_dir(from: &Path, to: &Path) {
    copy_dir_except(from, to, &[]);
}

/// A pilot with no `tests/` or `.factory/evidence/`: a workspace before its
/// first scaffold.
pub fn copy_pilot_without_tests(from: &Path, to: &Path) {
    copy_dir_except(from, to, &["tests", "evidence"]);
}

fn copy_dir_except(from: &Path, to: &Path, skip: &[&str]) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if skip.iter().any(|s| name.to_string_lossy() == *s) {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type().unwrap().is_dir() {
            copy_dir_except(&entry.path(), &target, skip);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}
