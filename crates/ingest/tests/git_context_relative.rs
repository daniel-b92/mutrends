//! `GitContext::capture` with a relative directory, from inside the repository.
//!
//! Discovery spells the work tree relative to the current directory then (`..`, or empty at the
//! top). The test changes the current directory, which is per process, so it has this test binary
//! to itself.

use std::fs;
use std::path::Path;
use std::process::Command;

use mutrends_ingest::git::GitContext;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_root_is_absolute_when_the_directory_is_given_relative() {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q"]);
    fs::create_dir_all(dir.path().join("src/deep")).unwrap();
    fs::write(dir.path().join("src/deep/a.txt"), "a\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "first"]);
    let top = dir.path().canonicalize().unwrap();
    let start = std::env::current_dir().unwrap();

    for (cwd, rel) in [
        (top.clone(), "."),
        (top.join("src"), "."),
        (top.join("src/deep"), ".."),
        (top.join("src/deep"), "../.."),
        (top.join("src"), "deep"),
    ] {
        std::env::set_current_dir(&cwd).unwrap();
        let ctx = GitContext::capture(Path::new(rel)).unwrap();
        assert_eq!(ctx.root, top, "{rel:?} from {}", cwd.display());
        assert!(!ctx.dirty);
    }
    std::env::set_current_dir(start).unwrap();
}
