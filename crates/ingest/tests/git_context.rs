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
    // `root` is compared as returned, not canonicalized, so a relative or unresolved root fails.
    let dir = repo();
    let top = dir.path().canonicalize().unwrap();
    assert_eq!(capture(dir.path()).root, top);
    assert_eq!(capture(&dir.path().join("src")).root, top);
}

#[cfg(unix)]
#[test]
fn the_root_is_resolved_when_the_directory_is_reached_through_a_symlink() {
    let dir = repo();
    let links = TempDir::new().unwrap();
    let link = links.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    let top = dir.path().canonicalize().unwrap();
    assert_eq!(capture(&link).root, top);
    assert_eq!(capture(&link.join("src")).root, top);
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
fn names_each_changed_file_once_from_the_top_of_the_work_tree() {
    let dir = repo();
    assert!(capture(dir.path()).changed.is_empty());
    // Differs both in the index and in the work tree.
    fs::write(dir.path().join("src/b.txt"), "staged\n").unwrap();
    git(dir.path(), &["add", "src/b.txt"]);
    fs::write(dir.path().join("src/b.txt"), "changed again\n").unwrap();
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    fs::write(dir.path().join("untracked.txt"), "u\n").unwrap();

    let ctx = capture(&dir.path().join("src"));

    assert_eq!(ctx.changed, ["a.txt", "src/b.txt"]);
}

#[test]
fn rewriting_a_file_with_the_same_content_is_not_dirty() {
    let dir = repo();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(dir.path().join("a.txt"), "a\n").unwrap();
    assert!(!capture(dir.path()).dirty);
}

/// Makes `path` unreadable so the status must read it but can't: its mtime is changed first, so
/// the stat no longer matches the index. Returns `false` if it is still readable (e.g. as root).
#[cfg(unix)]
fn make_unreadable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::thread::sleep(std::time::Duration::from_millis(20));
    let content = fs::read(path).unwrap();
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(path).is_ok() {
        eprintln!(
            "skipped: {} is still readable, running as root?",
            path.display()
        );
        return false;
    }
    true
}

#[cfg(unix)]
#[test]
fn an_unreadable_tracked_file_is_an_error_not_clean() {
    let dir = repo();
    if !make_unreadable(&dir.path().join("a.txt")) {
        return;
    }
    let result = GitContext::capture(dir.path());
    assert!(matches!(result, Err(GitError::Read { .. })), "{result:?}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_tracked_file_next_to_a_changed_one_is_never_clean() {
    // Which of the two the status meets first is not fixed, so dirty and an error are both
    // right; clean is not.
    let dir = repo();
    if !make_unreadable(&dir.path().join("a.txt")) {
        return;
    }
    fs::write(dir.path().join("src/b.txt"), "changed\n").unwrap();
    let result = GitContext::capture(dir.path());
    assert!(
        !matches!(result, Ok(GitContext { dirty: false, .. })),
        "{result:?}"
    );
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
