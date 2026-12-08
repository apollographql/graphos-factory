use std::collections::BTreeSet;
use std::process::Command;
use std::{path::Path, path::PathBuf};

fn output(command: &mut Command) -> Option<String> {
    raw(command).map(|stdout| stdout.trim().to_string())
}

fn raw(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Git in `dir`, never writing the index: a `git status` that refreshes the
/// index would change a file this script watches and make it rerun forever.
fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.env("GIT_OPTIONAL_LOCKS", "0").arg("-C").arg(dir);
    command
}

fn rerun_if_changed(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

/// The `-z` porcelain v1 entries' paths: both sides of a rename or copy.
fn status_paths(status: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut fields = status.split('\0').filter(|field| !field.is_empty());
    while let Some(entry) = fields.next() {
        let (code, path) = entry.split_at(entry.len().min(3));
        paths.push(path.to_string());
        if code.contains('R') || code.contains('C') {
            paths.extend(fields.next().map(str::to_string));
        }
    }
    paths
}

/// What can change the dirty stamp, as `rerun-if-changed` lines. Cargo has no
/// early cutoff: a rerun recompiles the core and everything built on it, even
/// when the stamp comes out the same, so the script reruns only when the
/// stamp can have changed.
///
/// A dirty tree becomes clean only once every entry `git status` lists is
/// resolved, the last one included, so it watches one entry: the one changed
/// longest ago, the least likely to be the file being edited. Resolving the
/// others leaves the tree dirty, and resolving that one reruns the script,
/// which then watches one of the rest. A clean tree becomes dirty by any change, so it watches every
/// file Git sees, as the largest directories that hold no ignored directory
/// (Cargo walks a directory recursively, and an ignored one such as the
/// target directory changes on every build) and, in a directory that does
/// hold one, its own files one by one. A file created directly in such a
/// directory (the repository root or `crate/`) after a clean build is the one
/// change it does not see: it cannot change what the binary was built from.
fn watch_tree(top: &Path, status: &str) {
    if !status.is_empty() {
        let paths: Vec<PathBuf> = status_paths(status)
            .iter()
            .map(|path| {
                let path = top.join(path.trim_end_matches('/'));
                // An untracked nested repository is listed as a directory: its
                // `.git` goes away with it, and Cargo never walks its build output.
                let marker = path.join(".git");
                if marker.exists() {
                    marker
                } else {
                    path
                }
            })
            .collect();
        // A deleted file's missing path reruns the script on every
        // invocation, so it is watched only when every entry is a deletion.
        let oldest = paths
            .iter()
            .filter_map(|path| Some((std::fs::metadata(path).ok()?.modified().ok()?, path)))
            .min()
            .map(|(_, path)| path);
        rerun_if_changed(oldest.unwrap_or(&paths[0]));
        return;
    }
    let listed = |extra: &[&str]| {
        let mut command = git(top);
        command.args(["ls-files", "-z", "--others", "--exclude-standard"]);
        command.args(extra);
        raw(&mut command).map(|out| {
            out.split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
    };
    let (Some(files), Some(ignored)) =
        (listed(&["--cached"]), listed(&["--ignored", "--directory"]))
    else {
        rerun_if_changed(&top.join(".provenance-always-rerun"));
        return;
    };
    // Every directory above an ignored directory, the root among them.
    let mut split: BTreeSet<&Path> = BTreeSet::from([Path::new("")]);
    for dir in ignored.iter().filter(|path| path.ends_with('/')) {
        split.extend(Path::new(dir.trim_end_matches('/')).ancestors().skip(1));
    }
    let mut watched = BTreeSet::new();
    for file in &files {
        let file = Path::new(file);
        let dir = file
            .ancestors()
            .skip(1)
            .filter(|dir| !split.contains(dir))
            .last();
        watched.insert(dir.unwrap_or(file));
    }
    for path in watched {
        rerun_if_changed(&top.join(path));
    }
}

fn main() {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"),
    );
    let root = manifest_dir.parent().unwrap_or(Path::new(&manifest_dir));
    let revision = output(git(root).args(["rev-parse", "HEAD"]));
    let top = output(git(root).args(["rev-parse", "--show-toplevel"])).map(PathBuf::from);
    let status = top.as_ref().and_then(|top| {
        raw(git(top).args(["status", "--porcelain", "-z", "--untracked-files=all"]))
    });
    // A missing revision or unreadable status is not evidence of a clean tree.
    let dirty = match (&revision, &status) {
        (Some(_), Some(status)) => !status.is_empty(),
        _ => true,
    };
    let rustc = output(Command::new("rustc").arg("--version")).unwrap_or_else(|| "unknown".into());
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".into());

    println!(
        "cargo:rustc-env=GRAPHOS_FACTORY_CORE_BUILD_REVISION={}",
        revision.as_deref().unwrap_or("unknown")
    );
    println!("cargo:rustc-env=GRAPHOS_FACTORY_CORE_BUILD_DIRTY={dirty}");
    println!("cargo:rustc-env=GRAPHOS_FACTORY_CORE_BUILD_RUSTC={rustc}");
    println!("cargo:rustc-env=GRAPHOS_FACTORY_CORE_BUILD_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");

    // The core scripts directory, `graphos-factory-core/scripts/` at the repository root:
    // the core's own path, never a target's. `provenance` embeds the
    // toolchain pins from it; the core suite runs the wrappers from it.
    let repo = root.parent().unwrap_or(root);
    let scripts = repo.join("graphos-factory-core/scripts");
    assert!(
        scripts.join("toolchain.sh").is_file(),
        "expected the core scripts at {}, with toolchain.sh",
        scripts.display()
    );
    println!(
        "cargo:rustc-env=GRAPHOS_FACTORY_CORE_SCRIPTS_DIR={}",
        scripts.display()
    );
    println!(
        "cargo:rustc-env=GRAPHOS_FACTORY_CORE_SKILL_DIR={}",
        scripts.parent().unwrap_or(&scripts).display()
    );
    rerun_if_changed(&scripts.join("toolchain.sh"));

    let (Some(top), Some(status), Some(_)) = (top, status, revision) else {
        // Without a readable checkout there is nothing precise to watch: an
        // intentionally missing path reruns this script on every invocation.
        rerun_if_changed(&manifest_dir.join(".provenance-always-rerun"));
        return;
    };
    // The revision: HEAD, the branch it names (a loose ref, or the directory
    // where a packed one would be written loose, and packed-refs), the index
    // (`git rm --cached` dirties a tree without touching a file), and the
    // exclude files outside the tree, which can hide or reveal untracked files.
    let git_path = |name: &str| {
        output(git(root).args(["rev-parse", "--path-format=absolute", "--git-path", name]))
            .map(PathBuf::from)
    };
    let mut watched: Vec<PathBuf> = ["HEAD", "index", "packed-refs", "info/exclude"]
        .into_iter()
        .filter_map(git_path)
        .collect();
    if let Some(reference) = output(git(root).args(["symbolic-ref", "-q", "HEAD"])) {
        if let Some(path) = git_path(&reference) {
            watched.extend(
                path.ancestors()
                    .find(|path| path.exists())
                    .map(Path::to_path_buf),
            );
        }
    }
    watched.extend(
        output(git(root).args(["config", "--path", "core.excludesFile"])).map(PathBuf::from),
    );
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    watched.extend(config_home.map(|dir| dir.join("git/ignore")));
    for path in watched.iter().filter(|path| path.exists()) {
        rerun_if_changed(path);
    }
    watch_tree(&top, &status);
}
