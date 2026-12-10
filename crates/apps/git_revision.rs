use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) fn emit() {
    println!("cargo:rerun-if-changed=build.rs");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let revision = git_revision(&root);
    println!(
        "cargo:rustc-env=NOCKCHAIN_GIT_SHA={}",
        revision.as_deref().unwrap_or("unknown")
    );
}

fn git_revision(root: &Path) -> Option<String> {
    // An archive may be unpacked inside another repository; don't stamp its SHA.
    let metadata = root.join(".git");
    if !metadata.exists() {
        return None;
    }
    if metadata.is_file() {
        watch(&metadata);
    }

    let paths = git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-path", "HEAD", "--git-common-dir"],
    )?;
    let (head, common_dir) = paths.split_once('\n')?;
    let head = Path::new(head);
    watch(head);
    if let Ok(contents) = fs::read_to_string(head) {
        if let Some(reference) = contents.trim_end().strip_prefix("ref: ") {
            let common_dir = Path::new(common_dir);
            let reference = common_dir.join(reference);
            if reference.is_file() {
                watch(&reference);
            } else {
                let packed_refs = common_dir.join("packed-refs");
                if packed_refs.is_file() {
                    watch(&packed_refs);
                }
                // The next commit on a packed branch can create a loose ref.
                if let Some(parent) = reference.ancestors().skip(1).find(|path| path.is_dir()) {
                    watch(parent);
                }
            }
        }
    }
    git(root, &["rev-parse", "--verify", "HEAD"])
}

fn watch(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut stdout = String::from_utf8(output.stdout).ok()?;
    stdout.truncate(stdout.trim_end().len());
    Some(stdout)
}
