//! Embeds the git commit (`git describe --always --dirty`) as `MW_GIT_COMMIT` for `--diagnose` and the
//! diagnostics report (DESIGN §11). "onbekend" outside a git checkout.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn main() {
    let commit = git(&["describe", "--always", "--dirty"]).unwrap_or_else(|| "onbekend".to_owned());
    println!("cargo:rustc-env=MW_GIT_COMMIT={commit}");
    // Rerun on a new commit or checkout (HEAD, its reflog, the index) and on source changes (dirty state).
    for p in ["HEAD", "logs/HEAD", "index"] {
        if let Some(path) = git(&["rev-parse", "--git-path", p]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
}
