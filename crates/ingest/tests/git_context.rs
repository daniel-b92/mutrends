//! `GitContext::capture` against real repositories made with the `git` command line.

use std::fs;
use std::path::Path;
use std::process::Command;

use mutrends_ingest::git::{GitContext, GitError};
use tempfile::TempDir;

/// Runs `git` in `dir` with a fixed identity and no user or system config.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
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
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A repository on `main` with one commit that has `a.txt` and `src/b.txt`.
fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q"]);
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("a.txt"), "a\n").unwrap();
    fs::write(dir.path().join("src/b.txt"), "b\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "first"]);
    dir
}

fn capture(dir: &Path) -> GitContext {
    GitContext::capture(dir).unwrap()
}

#[test]
fn captures_a_clean_root_commit() {
    let dir = repo();
    let ctx = capture(dir.path());
    assert_eq!(ctx.commit, git(dir.path(), &["rev-parse", "HEAD"]));
    assert_eq!(ctx.commit.len(), 40);
    assert!(ctx.parents.is_empty());
    assert_eq!(ctx.branch.as_deref(), Some("main"));
    assert!(!ctx.dirty);
}

#[test]
fn the_root_is_the_top_of_the_work_tree_even_from_a_subdirectory() {
    let dir = repo();
    let top = dir.path().canonicalize().unwrap();
    let from_top = capture(dir.path()).root.canonicalize().unwrap();
    let from_sub = capture(&dir.path().join("src"))
        .root
        .canonicalize()
        .unwrap();
    assert_eq!(from_top, top);
    assert_eq!(from_sub, top);
}

#[test]
fn captures_the_parent_of_a_commit() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
    git(dir.path(), &["commit", "-q", "-a", "-m", "second"]);
    let ctx = capture(dir.path());
    assert_ne!(ctx.commit, first);
    assert_eq!(ctx.parents, [first]);
    assert!(!ctx.dirty);
}

#[test]
fn captures_both_parents_of_a_merge_in_order() {
    let dir = repo();
    git(dir.path(), &["checkout", "-q", "-b", "side"]);
    fs::write(dir.path().join("side.txt"), "s\n").unwrap();
    git(dir.path(), &["add", "side.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "side"]);
    let side = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["checkout", "-q", "main"]);
    fs::write(dir.path().join("main.txt"), "m\n").unwrap();
    git(dir.path(), &["add", "main.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "main"]);
    let main = git(dir.path(), &["rev-parse", "HEAD"]);
    git(
        dir.path(),
        &["merge", "-q", "--no-ff", "-m", "merge", "side"],
    );

    let ctx = capture(dir.path());
    assert_eq!(ctx.parents, [main, side]);
    assert_eq!(ctx.commit, git(dir.path(), &["rev-parse", "HEAD"]));
}

#[test]
fn keeps_the_slash_in_a_branch_name() {
    let dir = repo();
    git(dir.path(), &["checkout", "-q", "-b", "feature/x"]);
    assert_eq!(capture(dir.path()).branch.as_deref(), Some("feature/x"));
}

#[test]
fn a_detached_head_has_no_branch() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["checkout", "-q", "--detach"]);
    let ctx = capture(dir.path());
    assert_eq!(ctx.branch, None);
    assert_eq!(ctx.commit, first);
}

#[test]
fn a_tag_is_not_a_branch() {
    // `refs/tags/...` must not be mistaken for a branch, and a checked-out tag is detached.
    let dir = repo();
    git(dir.path(), &["tag", "v1"]);
    git(dir.path(), &["checkout", "-q", "v1"]);
    assert_eq!(capture(dir.path()).branch, None);
}

#[test]
fn a_changed_tracked_file_makes_the_tree_dirty() {
    let dir = repo();
    fs::write(dir.path().join("src/b.txt"), "changed\n").unwrap();
    assert!(capture(dir.path()).dirty);
}

#[test]
fn a_deleted_tracked_file_makes_the_tree_dirty() {
    let dir = repo();
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    assert!(capture(dir.path()).dirty);
}

#[test]
fn a_staged_change_makes_the_tree_dirty() {
    let dir = repo();
    fs::write(dir.path().join("new.txt"), "n\n").unwrap();
    git(dir.path(), &["add", "new.txt"]);
    assert!(capture(dir.path()).dirty);
}

#[test]
fn a_staged_change_that_is_undone_in_the_work_tree_is_still_dirty() {
    // The index differs from HEAD, although the work tree matches it again.
    let dir = repo();
    fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
    git(dir.path(), &["add", "a.txt"]);
    fs::write(dir.path().join("a.txt"), "a\n").unwrap();
    assert!(capture(dir.path()).dirty);
}

#[test]
fn rewriting_a_file_with_the_same_content_is_not_dirty() {
    let dir = repo();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(dir.path().join("a.txt"), "a\n").unwrap();
    assert!(!capture(dir.path()).dirty);
}

#[test]
fn untracked_files_do_not_make_the_tree_dirty() {
    // A known limitation, see the module docs.
    let dir = repo();
    fs::write(dir.path().join("untracked.txt"), "u\n").unwrap();
    assert!(!capture(dir.path()).dirty);
}

#[test]
fn ignored_files_do_not_make_the_tree_dirty() {
    let dir = repo();
    fs::write(dir.path().join(".gitignore"), ".mutrends/\n").unwrap();
    git(dir.path(), &["add", ".gitignore"]);
    git(dir.path(), &["commit", "-q", "-m", "ignore"]);
    fs::create_dir(dir.path().join(".mutrends")).unwrap();
    fs::write(dir.path().join(".mutrends/run.json"), "{}").unwrap();
    assert!(!capture(dir.path()).dirty);
}

#[test]
fn a_repository_without_a_commit_is_an_error() {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q"]);
    assert!(matches!(
        GitContext::capture(dir.path()),
        Err(GitError::NoCommits(_))
    ));
}

#[test]
fn a_bare_repository_is_an_error() {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q", "--bare"]);
    assert!(matches!(
        GitContext::capture(dir.path()),
        Err(GitError::Bare(_))
    ));
}

#[test]
fn a_directory_outside_any_repository_is_an_error() {
    // Assumes the temp dir is not inside a repository, which holds for the usual `/tmp`.
    let dir = TempDir::new().unwrap();
    let err = GitContext::capture(dir.path());
    assert!(
        matches!(err, Err(GitError::NotARepository { .. })),
        "{err:?}"
    );
}
