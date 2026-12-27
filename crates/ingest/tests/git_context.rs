//! `GitContext::capture` against real repositories made with the `git` command line.

use std::fs;
use std::path::Path;
use std::process::Command;

use mutrends_ingest::git::{Changes, Commits, GitContext, GitError, Rename};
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

/// Checks that `root` is the directory `dir`, absolute and with symlinks resolved.
#[track_caller]
fn assert_is_root(root: &Path, dir: &Path) {
    let top = dir.canonicalize().unwrap();
    // As returned, not canonicalized, so a relative or unresolved root fails.
    #[cfg(unix)]
    assert_eq!(root, top);
    // On Windows, `canonicalize` spells it another way: `\\?\C:\…`, with long names for short
    // ones such as `RUNNER~1`.
    #[cfg(not(unix))]
    {
        assert!(root.is_absolute(), "{}", root.display());
        assert_eq!(root.canonicalize().unwrap(), top);
    }
}

#[test]
fn the_root_is_the_top_of_the_work_tree_even_from_a_subdirectory() {
    let dir = repo();
    assert_is_root(&capture(dir.path()).root, dir.path());
    assert_is_root(&capture(&dir.path().join("src")).root, dir.path());
}

#[cfg(unix)]
#[test]
fn the_root_is_resolved_when_the_directory_is_reached_through_a_symlink() {
    let dir = repo();
    let links = TempDir::new().unwrap();
    let link = links.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    assert_is_root(&capture(&link).root, dir.path());
    assert_is_root(&capture(&link.join("src")).root, dir.path());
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

fn commits(dir: &Path) -> Commits {
    Commits::open(dir).unwrap()
}

/// Commits everything in `dir` and returns the commit.
fn commit_all(dir: &Path) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "change"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn files(list: &[&str]) -> Vec<String> {
    list.iter().map(|path| path.to_string()).collect()
}

#[test]
fn gives_the_parents_of_commits() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["checkout", "-q", "-b", "side"]);
    fs::write(dir.path().join("side.txt"), "s\n").unwrap();
    let side = commit_all(dir.path());
    git(dir.path(), &["checkout", "-q", "main"]);
    fs::write(dir.path().join("main.txt"), "m\n").unwrap();
    let main = commit_all(dir.path());
    git(
        dir.path(),
        &["merge", "-q", "--no-ff", "-m", "merge", "side"],
    );
    let merge = git(dir.path(), &["rev-parse", "HEAD"]);

    let commits = commits(&dir.path().join("src"));

    assert_is_root(commits.root().unwrap(), dir.path());
    assert_eq!(commits.parents(&first).unwrap(), Some(Vec::new()));
    assert_eq!(commits.parents(&side).unwrap(), Some(vec![first]));
    assert_eq!(commits.parents(&merge).unwrap(), Some(vec![main, side]));
}

#[test]
fn a_commit_the_repository_does_not_have_is_unknown() {
    let dir = repo();
    let head = git(dir.path(), &["rev-parse", "HEAD"]);
    let tree = git(dir.path(), &["rev-parse", "HEAD^{tree}"]);
    let commits = commits(dir.path());

    for missing in [&"1".repeat(40), &tree, "HEAD", ""] {
        assert_eq!(commits.parents(missing).unwrap(), None, "{missing:?}");
        assert_eq!(commits.changes(&head, missing).unwrap(), None);
        assert_eq!(commits.changes(missing, &head).unwrap(), None);
    }
}

#[test]
fn a_shallow_clone_does_not_have_the_older_commits() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
    let second = commit_all(dir.path());
    let clone = TempDir::new().unwrap();
    let url = format!("file://{}", dir.path().display());
    git(clone.path(), &["clone", "-q", "--depth", "1", &url, "."]);

    let commits = commits(clone.path());

    assert_eq!(commits.parents(&second).unwrap(), Some(vec![first.clone()]));
    assert_eq!(commits.parents(&first).unwrap(), None);
    assert_eq!(commits.changes(&first, &second).unwrap(), None);
}

#[test]
fn lists_the_changed_files_and_a_renamed_one_as_deleted_and_added() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    fs::create_dir(dir.path().join("lib")).unwrap();
    fs::rename(dir.path().join("src/b.txt"), dir.path().join("lib/c.txt")).unwrap();
    fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
    let second = commit_all(dir.path());
    let commits = commits(dir.path());

    let changes = commits.changes(&first, &second).unwrap();

    assert_eq!(
        changes,
        Some(Changes {
            added: files(&["lib/c.txt"]),
            deleted: files(&["src/b.txt"]),
            modified: files(&["a.txt"]),
            renamed: vec![rename("src/b.txt", "lib/c.txt")],
            maybe_renamed: Vec::new(),
        })
    );
    assert_eq!(
        commits.changes(&second, &second).unwrap(),
        Some(Changes::default())
    );
}

fn rename(from: &str, to: &str) -> Rename {
    Rename {
        from: from.to_string(),
        to: to.to_string(),
    }
}

/// Ten lines that start with `name`, so that two of them have nothing in common.
fn lines(name: &str) -> String {
    (0..10)
        .map(|line| format!("{name} line number {line}\n"))
        .collect()
}

#[test]
fn finds_renamed_files_with_edits_whatever_the_config_says() {
    let dir = repo();
    for name in ["one", "two", "three"] {
        fs::write(dir.path().join(name), lines(name)).unwrap();
    }
    let first = commit_all(dir.path());
    // One line of ten changes, all of them change, and the file is only deleted.
    fs::remove_file(dir.path().join("one")).unwrap();
    let edited = lines("one").replace("number 3", "number three");
    fs::write(dir.path().join("src/one"), edited).unwrap();
    fs::remove_file(dir.path().join("two")).unwrap();
    fs::write(dir.path().join("other"), lines("other")).unwrap();
    fs::remove_file(dir.path().join("three")).unwrap();
    let second = commit_all(dir.path());

    for config in [["diff.renames", "false"], ["diff.renameLimit", "1"]] {
        git(dir.path(), &["config", config[0], config[1]]);

        let changes = commits(dir.path()).changes(&first, &second).unwrap();

        let changes = changes.unwrap();
        assert_eq!(changes.renamed, [rename("one", "src/one")], "{config:?}");
        assert_eq!(changes.deleted, files(&["one", "three", "two"]));
        assert_eq!(changes.added, files(&["other", "src/one"]));
    }
}

#[test]
fn git_attributes_do_not_change_what_is_renamed() {
    // Eleven of twenty short lines stay. With CRLF, that is 55% of the bytes of a binary file, but
    // only 44% for a text file, whose CRs don't count.
    let content = |changed| -> String {
        let letter = |line| if line < changed { 'z' } else { 'k' };
        (0..20)
            .map(|line| format!("{}{line:02};\r\n", letter(line)))
            .collect()
    };
    let dir = repo();
    fs::write(dir.path().join("one"), content(0)).unwrap();
    let first = commit_all(dir.path());
    fs::remove_file(dir.path().join("one")).unwrap();
    fs::write(dir.path().join("moved"), content(9)).unwrap();
    let second = commit_all(dir.path());

    let renames = || {
        let changes = commits(dir.path()).changes(&first, &second).unwrap();
        changes.unwrap().renamed
    };
    let git_finds_it = || {
        let arguments = ["diff", "-M50%", "--diff-filter=R", "--name-status"];
        let renamed = git(dir.path(), &[&arguments[..], &[&first, &second]].concat());
        !renamed.is_empty()
    };
    assert_eq!(renames(), []);

    // Each of these makes the files binary.
    let info = dir.path().join(".git/info/attributes");
    fs::create_dir_all(info.parent().unwrap()).unwrap();
    let users = dir.path().join(".git/users-attributes");
    let users_path = users.to_str().unwrap();
    let staged = dir.path().join(".gitattributes");
    type SetUp<'a> = (&'a str, &'a dyn Fn(), &'a dyn Fn());
    let cases: [SetUp; 4] = [
        (
            "info/attributes",
            &|| fs::write(&info, "* -diff\n").unwrap(),
            &|| fs::remove_file(&info).unwrap(),
        ),
        (
            "the user's attributes",
            &|| {
                fs::write(&users, "* binary\n").unwrap();
                git(dir.path(), &["config", "core.attributesFile", users_path]);
            },
            &|| {
                git(dir.path(), &["config", "--unset", "core.attributesFile"]);
            },
        ),
        (
            "a diff driver",
            &|| {
                fs::write(&info, "* diff=blob\n").unwrap();
                git(dir.path(), &["config", "diff.blob.binary", "true"]);
            },
            &|| fs::remove_file(&info).unwrap(),
        ),
        (
            "a staged .gitattributes",
            &|| {
                fs::write(&staged, "* -diff\n").unwrap();
                git(dir.path(), &["add", ".gitattributes"]);
            },
            &|| {},
        ),
    ];
    for (name, set_up, tear_down) in cases {
        set_up();
        assert!(git_finds_it(), "{name} has no effect");
        assert_eq!(renames(), [], "{name}");
        tear_down();
    }
}

#[test]
fn a_partial_clone_without_the_contents_does_not_know_the_renames() {
    let dir = repo();
    fs::write(dir.path().join("one"), lines("one")).unwrap();
    let first = commit_all(dir.path());
    fs::remove_file(dir.path().join("one")).unwrap();
    let edited = lines("one").replace("number 3", "number three");
    fs::write(dir.path().join("moved"), edited).unwrap();
    commit_all(dir.path());
    // A submodule replaces another file.
    let entry = format!("160000,{first},a.txt");
    git(dir.path(), &["rm", "-q", "--cached", "a.txt"]);
    let arguments = ["update-index", "--add", "--cacheinfo", &entry];
    git(dir.path(), &arguments);
    git(dir.path(), &["commit", "-q", "-m", "change"]);
    let second = git(dir.path(), &["rev-parse", "HEAD"]);
    // As in a partial clone.
    let blob = git(dir.path(), &["rev-parse", &format!("{first}:one")]);
    let object = format!(".git/objects/{}/{}", &blob[..2], &blob[2..]);
    fs::remove_file(dir.path().join(object)).unwrap();

    let changes = commits(dir.path()).changes(&first, &second).unwrap();

    let expected = Changes {
        added: files(&["moved"]),
        deleted: files(&["a.txt", "one"]),
        // Not `a.txt`.
        maybe_renamed: files(&["one"]),
        ..Changes::default()
    };
    assert_eq!(changes, Some(expected));
}

#[test]
fn a_bare_repository_has_commits_but_no_root() {
    let dir = repo();
    let head = git(dir.path(), &["rev-parse", "HEAD"]);
    let bare = TempDir::new().unwrap();
    let url = dir.path().to_str().unwrap();
    git(bare.path(), &["clone", "-q", "--bare", url, "."]);

    let commits = commits(bare.path());

    assert_eq!(commits.root(), None);
    assert_eq!(commits.parents(&head).unwrap(), Some(Vec::new()));
}

#[test]
fn a_file_that_a_submodule_replaces_is_listed_as_deleted() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    // Only the entry in the tree matters, so there is no need for another repository.
    git(dir.path(), &["rm", "-q", "--cached", "a.txt"]);
    let entry = format!("160000,{first},a.txt");
    git(
        dir.path(),
        &["update-index", "--add", "--cacheinfo", &entry],
    );
    git(dir.path(), &["commit", "-q", "-m", "change"]);
    let second = git(dir.path(), &["rev-parse", "HEAD"]);
    let commits = commits(dir.path());

    let gone = Changes {
        deleted: files(&["a.txt"]),
        ..Changes::default()
    };
    assert_eq!(commits.changes(&first, &second).unwrap(), Some(gone));
    let back = Changes {
        added: files(&["a.txt"]),
        ..Changes::default()
    };
    assert_eq!(commits.changes(&second, &first).unwrap(), Some(back));
}

#[test]
fn gives_the_content_of_files_at_commits() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    fs::write(dir.path().join("src/b.txt"), "changed\n").unwrap();
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    let second = commit_all(dir.path());

    let commits = commits(dir.path());

    let file = |commit: &str, path| commits.file(commit, path).unwrap();
    assert_eq!(file(&first, "a.txt"), Some(b"a\n".to_vec()));
    assert_eq!(file(&first, "src/b.txt"), Some(b"b\n".to_vec()));
    assert_eq!(file(&second, "src/b.txt"), Some(b"changed\n".to_vec()));
    // Not there, a directory, or below a file.
    assert_eq!(file(&second, "a.txt"), None);
    assert_eq!(file(&second, "src"), None);
    assert_eq!(file(&second, "src/b.txt/c"), None);
    // A commit that the repository doesn't have, and an id that isn't one.
    assert_eq!(file(&"1".repeat(40), "a.txt"), None);
    assert_eq!(file("nothing", "a.txt"), None);
}

#[test]
fn a_file_without_its_content_is_no_file() {
    let dir = repo();
    let first = git(dir.path(), &["rev-parse", "HEAD"]);
    let blob = git(dir.path(), &["rev-parse", "HEAD:src/b.txt"]);
    // As in a partial clone.
    let object = format!(".git/objects/{}/{}", &blob[..2], &blob[2..]);
    fs::remove_file(dir.path().join(object)).unwrap();

    let found = commits(dir.path()).file(&first, "src/b.txt").unwrap();

    assert_eq!(found, None);
}

#[cfg(unix)]
#[test]
fn a_symlink_is_no_regular_file() {
    let dir = repo();
    std::os::unix::fs::symlink("a.txt", dir.path().join("link")).unwrap();
    let commit = commit_all(dir.path());

    assert_eq!(commits(dir.path()).file(&commit, "link").unwrap(), None);
}
