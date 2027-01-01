//! `mutrends ingest`, run as a process in real repositories made with the `git` command line.

use std::fs;
use std::path::Path;

use mutrends_archive::{Archive, LineRange, Mode, Origin, ScopedFile};
use serde_json::{Value, json};
use tempfile::TempDir;

mod common;

use common::*;

#[test]
fn stores_the_report_with_the_state_of_the_repository() {
    let repo = Repo::new(&["src/a.js"]);
    let first = git(repo.path(), &["rev-parse", "HEAD"]);
    write(repo.path(), "README.md", "read me\n");
    let commit = commit_all(repo.path());
    let report = bytes(&report(&["src/a.js"]));

    let summary = succeeded(&repo.ingest(&report, &[]));

    let run = repo.only_run();
    assert_eq!(run.report, report);
    let metadata = run.metadata;
    assert_eq!(metadata.commit, commit);
    assert_eq!(metadata.parents, [first]);
    assert_eq!(metadata.branch.as_deref(), Some("main"));
    assert!(!metadata.dirty);
    assert_eq!(metadata.engine.name, "stryker");
    assert_eq!(metadata.engine.version.as_deref(), Some("10.2.0"));
    assert_eq!(metadata.mode, Mode::Full);
    assert_eq!(metadata.origin, Origin::Local);
    assert_eq!(metadata.started_at_ms, None);
    assert_eq!(metadata.duration_ms, None);
    assert_eq!(metadata.run_dir, "");
    assert_eq!(metadata.scope, None);

    for expected in [
        &format!("commit:   {} on main", &commit[..12]),
        "engine:   stryker 10.2.0, full run, local",
        "report:   1 mutant in 1 file",
        "statuses: 1 Survived",
    ] {
        assert!(summary.contains(expected), "{expected:?} in {summary}");
    }
    assert!(!summary.contains("Ephemeral"), "{summary}");
}

#[test]
fn takes_the_details_of_the_run_from_the_arguments() {
    let repo = Repo::new(&["a.js"]);
    let args = [
        "--mode",
        "diff",
        "--origin",
        "ci",
        "--branch",
        "topic",
        "--started-at",
        "1700000000",
        "--duration",
        "12.5",
    ];

    succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &args));

    let metadata = repo.only_run().metadata;
    assert_eq!(metadata.mode, Mode::Diff);
    assert_eq!(metadata.origin, Origin::Ci);
    assert_eq!(metadata.branch.as_deref(), Some("topic"));
    assert_eq!(metadata.started_at_ms, Some(1_700_000_000_000));
    assert_eq!(metadata.duration_ms, Some(12_500));
}

#[test]
fn a_report_of_an_incremental_run_says_so_itself() {
    let repo = Repo::new(&["a.js"]);
    let mut report = report(&["a.js"]);
    report["config"] = json!({ "incremental": true });

    succeeded(&repo.ingest(&bytes(&report), &[]));

    assert_eq!(repo.only_run().metadata.mode, Mode::Incremental);
}

/// A commit that is not in the test's repository.
const OTHER_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// A repository with a detached `HEAD`, and the commit it is at.
fn detached() -> (Repo, String) {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["checkout", "-q", "--detach"]);
    let commit = git(repo.path(), &["rev-parse", "HEAD"]);
    (repo, commit)
}

/// The branch recorded in `repo` with these variables, for its only run.
#[track_caller]
fn branch_in_ci(repo: &Repo, vars: &[(&str, &str)]) -> Option<String> {
    succeeded(&repo.ingest_in("", &bytes(&report(&["a.js"])), &[], vars));
    repo.only_run().metadata.branch
}

#[test]
fn takes_origin_and_the_branch_of_a_detached_head_from_ci() {
    let (repo, commit) = detached();
    let vars = [
        ("CI", "true"),
        ("GITHUB_HEAD_REF", ""),
        ("GITHUB_REF", "refs/heads/release"),
        ("GITHUB_REF_NAME", "release"),
        ("GITHUB_REF_TYPE", "branch"),
        ("GITHUB_SHA", &commit),
    ];

    assert_eq!(branch_in_ci(&repo, &vars).as_deref(), Some("release"));
    assert_eq!(repo.only_run().metadata.origin, Origin::Ci);

    let (repo, commit) = detached();
    let vars = [("CI_COMMIT_BRANCH", "release"), ("CI_COMMIT_SHA", &commit)];
    assert_eq!(branch_in_ci(&repo, &vars).as_deref(), Some("release"));
}

/// E.g. a `workflow_run` workflow that checks out the code of a pull request: GitHub names the
/// default branch and its last commit.
#[test]
fn a_commit_that_ci_did_not_start_for_is_not_on_the_branch_ci_names() {
    for commit in [&[][..], &[("GITHUB_SHA", OTHER_COMMIT)]] {
        let mut vars = vec![
            ("GITHUB_REF", "refs/heads/main"),
            ("GITHUB_REF_NAME", "main"),
            ("GITHUB_REF_TYPE", "branch"),
        ];
        vars.extend(commit);
        assert_eq!(branch_in_ci(&detached().0, &vars), None);
    }

    let vars = [
        ("CI_COMMIT_BRANCH", "main"),
        ("CI_COMMIT_SHA", OTHER_COMMIT),
    ];
    assert_eq!(branch_in_ci(&detached().0, &vars), None);
}

/// The branch recorded for a pull request of `head_repo` on GitHub. `ref_name` and `sha` are
/// `GITHUB_REF` and `GITHUB_SHA`, and `head_sha` is the last commit of the pull request.
#[track_caller]
fn branch_of_pull_request(
    repo: &Repo,
    head_repo: Value,
    ref_name: &str,
    sha: &str,
    head_sha: &str,
) -> Option<String> {
    let vars = [("GITHUB_HEAD_REF", "topic")];
    branch_of_pull_request_event(repo, head_repo, ref_name, sha, head_sha, &vars)
}

/// Like [`branch_of_pull_request`], but with `GITHUB_HEAD_REF` only if it is in `vars`.
#[track_caller]
fn branch_of_pull_request_event(
    repo: &Repo,
    head_repo: Value,
    ref_name: &str,
    sha: &str,
    head_sha: &str,
    vars: &[(&str, &str)],
) -> Option<String> {
    let path = repo.reports.path().join("event.json");
    let event = json!({ "pull_request": {
        "head": { "ref": "topic", "sha": head_sha, "repo": head_repo },
        "base": { "ref": "main", "repo": { "full_name": "owner/project" } }
    }});
    fs::write(&path, bytes(&event)).unwrap();
    let mut all = vec![
        ("GITHUB_EVENT_PATH", path.to_str().unwrap()),
        ("GITHUB_REF", ref_name),
        ("GITHUB_REF_NAME", ref_name.splitn(3, '/').nth(2).unwrap()),
        ("GITHUB_REF_TYPE", "branch"),
        ("GITHUB_SHA", sha),
    ];
    all.extend(vars);
    branch_in_ci(repo, &all)
}

/// GitHub sets no `GITHUB_HEAD_REF` for `pull_request_review`, and calls `7/merge` a branch.
#[test]
fn a_github_pull_request_event_without_a_head_ref_is_on_the_source_branch() {
    let merge = "refs/pull/7/merge";
    let branch = |name: &str| {
        let (repo, commit) = detached();
        let head_repo = json!({ "full_name": name });
        branch_of_pull_request_event(&repo, head_repo, merge, &commit, OTHER_COMMIT, &[])
    };
    assert_eq!(branch("owner/project").as_deref(), Some("topic"));
    let fork = branch("someone/project");
    assert_eq!(fork.as_deref(), Some("someone/project:topic"));

    // Without the event, the branch isn't known.
    let (repo, commit) = detached();
    let vars = [
        ("GITHUB_REF", merge),
        ("GITHUB_REF_NAME", "7/merge"),
        ("GITHUB_REF_TYPE", "branch"),
        ("GITHUB_SHA", &commit),
    ];
    assert_eq!(branch_in_ci(&repo, &vars), None);
}

/// A workflow can check out the branch of a pull request by name, so that `HEAD` is attached.
#[test]
fn a_fork_s_branch_that_is_checked_out_by_name_is_not_one_of_this_repository() {
    let attached = || {
        let repo = Repo::new(&["a.js"]);
        git(repo.path(), &["checkout", "-q", "-b", "topic"]);
        let commit = git(repo.path(), &["rev-parse", "HEAD"]);
        (repo, commit)
    };
    let github = |name: &str, on_head: bool| {
        let (repo, commit) = attached();
        let head = if on_head { &commit } else { OTHER_COMMIT };
        let head_repo = json!({ "full_name": name });
        branch_of_pull_request(&repo, head_repo, "refs/pull/7/merge", OTHER_COMMIT, head)
    };
    let fork = github("someone/project", true);
    assert_eq!(fork.as_deref(), Some("someone/project:topic"));
    assert_eq!(github("owner/project", true).as_deref(), Some("topic"));
    // CI says nothing about this commit, which may be one of this repository.
    assert_eq!(github("someone/project", false).as_deref(), Some("topic"));

    let (repo, commit) = attached();
    let vars = [
        ("CI_MERGE_REQUEST_PROJECT_PATH", "group/project"),
        ("CI_MERGE_REQUEST_SOURCE_PROJECT_PATH", "someone/project"),
        ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "topic"),
        ("CI_COMMIT_SHA", &commit),
    ];
    let args = ["--again", "--branch", "mine"];
    let fork = branch_in_ci(&repo, &vars);
    assert_eq!(fork.as_deref(), Some("someone/project:topic"));
    succeeded(&repo.ingest_in("", &bytes(&report(&["a.js"])), &args, &vars));
    assert_eq!(repo.runs()[1].metadata.branch.as_deref(), Some("mine"));
}

#[test]
fn a_github_pull_request_from_a_fork_is_not_on_a_branch_of_this_repository() {
    let branch = |head_repo: Value| {
        let (repo, commit) = detached();
        branch_of_pull_request(&repo, head_repo, "refs/pull/7/merge", &commit, OTHER_COMMIT)
    };

    let own = branch(json!({ "full_name": "owner/project" }));
    assert_eq!(own.as_deref(), Some("topic"));
    let fork = branch(json!({ "full_name": "someone/project" }));
    assert_eq!(fork.as_deref(), Some("someone/project:topic"));
    // The fork was deleted.
    assert_eq!(branch(Value::Null), None);
}

/// A workflow can check out the merge commit (the default), the last commit of the pull request,
/// or anything else. For `pull_request_target`, the default is the target branch.
#[test]
fn only_the_commits_of_a_github_pull_request_are_on_its_branch() {
    let merge = "refs/pull/7/merge";
    let branch = |ref_name, sha: Option<&str>, head_sha: Option<&str>| {
        let (repo, commit) = detached();
        let own = json!({ "full_name": "owner/project" });
        let (sha, head_sha) = (sha.unwrap_or(&commit), head_sha.unwrap_or(&commit));
        branch_of_pull_request(&repo, own, ref_name, sha, head_sha)
    };
    let other = Some(OTHER_COMMIT);

    // `None` is the commit that is checked out.
    assert_eq!(branch(merge, None, other).as_deref(), Some("topic"));
    assert_eq!(branch(merge, other, None).as_deref(), Some("topic"));
    assert_eq!(branch(merge, other, other), None);
    let target = "refs/heads/main";
    assert_eq!(branch(target, other, None).as_deref(), Some("topic"));
    assert_eq!(branch(target, None, other), None);
}

#[test]
fn a_github_pull_request_from_an_unknown_repository_has_no_branch() {
    let (repo, commit) = detached();
    let vars = [
        ("GITHUB_HEAD_REF", "main"),
        ("GITHUB_REF", "refs/pull/7/merge"),
        ("GITHUB_REF_NAME", "7/merge"),
        ("GITHUB_REF_TYPE", "branch"),
        ("GITHUB_SHA", &commit),
    ];

    assert_eq!(branch_in_ci(&repo, &vars), None);
}

#[test]
fn a_gitlab_merge_request_from_a_fork_is_not_on_a_branch_of_this_repository() {
    let branch = |source: Option<&str>| {
        let (repo, commit) = detached();
        let mut vars = vec![
            ("CI_MERGE_REQUEST_PROJECT_PATH", "group/project"),
            ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "main"),
            ("CI_COMMIT_SHA", &commit),
        ];
        vars.extend(source.map(|path| ("CI_MERGE_REQUEST_SOURCE_PROJECT_PATH", path)));
        branch_in_ci(&repo, &vars)
    };

    assert_eq!(branch(Some("group/project")).as_deref(), Some("main"));
    let fork = branch(Some("someone/project"));
    assert_eq!(fork.as_deref(), Some("someone/project:main"));
    assert_eq!(branch(None), None);
}

#[test]
fn only_the_commits_of_a_gitlab_merge_request_are_on_its_branch() {
    let branch = |sha: Option<&str>, source_sha: Option<&str>| {
        let (repo, commit) = detached();
        let vars = [
            ("CI_MERGE_REQUEST_PROJECT_PATH", "group/project"),
            ("CI_MERGE_REQUEST_SOURCE_PROJECT_PATH", "group/project"),
            ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "topic"),
            ("CI_COMMIT_SHA", sha.unwrap_or(&commit)),
            (
                "CI_MERGE_REQUEST_SOURCE_BRANCH_SHA",
                source_sha.unwrap_or(&commit),
            ),
        ];
        branch_in_ci(&repo, &vars)
    };

    // GitLab leaves the second one empty unless the pipeline is for the merged result.
    assert_eq!(branch(None, Some("")).as_deref(), Some("topic"));
    assert_eq!(branch(Some(OTHER_COMMIT), None).as_deref(), Some("topic"));
    assert_eq!(branch(Some(OTHER_COMMIT), Some("")), None);
}

#[test]
fn a_detached_head_outside_ci_has_no_branch() {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["checkout", "-q", "--detach"]);

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &[]));

    assert!(summary.contains("on no branch"), "{summary}");
    assert_eq!(repo.only_run().metadata.branch, None);
}

#[test]
fn the_current_branch_wins_over_the_one_from_ci() {
    let repo = Repo::new(&["a.js"]);
    let vars = [("GITHUB_HEAD_REF", "other")];

    succeeded(&repo.ingest_in("", &bytes(&report(&["a.js"])), &[], &vars));

    assert_eq!(repo.only_run().metadata.branch.as_deref(), Some("main"));
}

#[test]
fn a_run_on_a_dirty_tree_is_ephemeral() {
    let repo = Repo::new(&["a.js", "test.js"]);
    write(repo.path(), "test.js", "// a new test\n");

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(
        summary.contains("Ephemeral")
            && summary.contains("Tracked files differ from the commit: test.js"),
        "{summary}"
    );
}

/// The user has to see why the run is ephemeral, since the engine changed the file, not they.
#[test]
fn names_the_engines_own_output_if_git_tracks_it() {
    let repo = Repo::new(&["a.js", "reports/incremental.json"]);
    write(repo.path(), "reports/incremental.json", "{}\n");
    write(repo.path(), "new.js", SOURCE);

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js", "new.js"])), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(
        summary.contains("differ from the commit: reports/incremental.json")
            && summary.contains("report: new.js"),
        "{summary}"
    );
}

#[test]
fn a_run_that_mutated_an_untracked_file_is_ephemeral() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "new.js", SOURCE);

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js", "new.js"])), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(
        summary.contains("Git doesn't track files of the report: new.js"),
        "{summary}"
    );
}

/// Git tracks where the symlink points to, not what is there.
#[cfg(unix)]
#[test]
fn a_run_that_mutated_a_file_behind_a_tracked_symlink_is_ephemeral() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), ".gitignore", "build/\n");
    write(repo.path(), "build/gen.js", SOURCE);
    std::os::unix::fs::symlink("build/gen.js", repo.path().join("gen.js")).unwrap();
    commit_all(repo.path());

    let summary = succeeded(&repo.ingest(&bytes(&report(&["gen.js"])), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(summary.contains("report: gen.js"), "{summary}");
}

#[test]
fn a_second_run_is_not_made_dirty_by_the_archive_of_the_first() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));

    succeeded(&repo.ingest(&report, &[]));
    succeeded(&repo.ingest(&report, &["--again"]));

    let runs = repo.runs();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| !run.metadata.dirty));
}

#[test]
fn a_report_is_stored_once_per_commit() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));

    succeeded(&repo.ingest(&report, &[]));
    let second = succeeded(&repo.ingest(&report, &[]));

    assert!(second.contains("nothing stored"), "{second}");
    assert_eq!(repo.runs().len(), 1);

    succeeded(&repo.ingest(&report, &["--again"]));
    assert_eq!(repo.runs().len(), 2);
}

/// Packages with the same files can have the same report.
#[test]
fn the_same_report_of_another_package_or_engine_is_another_run() {
    let repo = Repo::new(&["packages/a/x.js", "packages/b/x.js"]);
    let report = bytes(&report(&["x.js"]));
    let in_a = ["--run-dir", "packages/a"];
    let in_b = ["--run-dir", "packages/b"];
    let other_engine = ["--run-dir", "packages/a", "--engine", "other"];

    succeeded(&repo.ingest(&report, &in_a));
    succeeded(&repo.ingest(&report, &in_b));
    succeeded(&repo.ingest(&report, &other_engine));

    let runs = repo.runs();
    let runs: Vec<_> = runs
        .iter()
        .map(|run| (&*run.metadata.run_dir, &*run.metadata.engine.name))
        .collect();
    let expected = [
        ("packages/a", "stryker"),
        ("packages/b", "stryker"),
        ("packages/a", "other"),
    ];
    assert_eq!(runs, expected);

    let repeated = succeeded(&repo.ingest(&report, &in_b));
    assert!(repeated.contains("nothing stored"), "{repeated}");
}

#[test]
fn a_report_left_over_from_another_commit_is_refused() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));
    succeeded(&repo.ingest(&report, &[]));
    let first = repo.only_run().metadata.commit;
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());

    let error = failed(&repo.ingest(&report, &[]));

    assert!(
        error.contains(&first) && error.contains("--again"),
        "{error}"
    );
    assert_eq!(repo.runs().len(), 1);

    // The engine did run again. From then on, the report is one of this commit too.
    succeeded(&repo.ingest(&report, &["--again"]));
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");
    assert_eq!(repo.runs().len(), 2);
}

#[test]
fn an_ephemeral_run_does_not_stand_in_for_a_clean_one() {
    let repo = Repo::new(&["a.js", "lock"]);
    let report = bytes(&report(&["a.js"]));
    write(repo.path(), "lock", "changed\n");
    succeeded(&repo.ingest(&report, &[]));
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");

    git(repo.path(), &["checkout", "-q", "lock"]);
    let out = repo.ingest(&report, &[]);
    succeeded(&out);
    // The engine may have used the change, and no commit has it.
    let warning = String::from_utf8(out.stderr).unwrap();
    let ephemeral = Archive::in_work_tree(repo.path()).runs().unwrap()[0].to_string();
    assert!(
        warning.starts_with("warning:") && warning.contains(&ephemeral),
        "{warning}"
    );

    let dirty: Vec<bool> = repo.runs().iter().map(|run| run.metadata.dirty).collect();
    assert_eq!(dirty, [true, false]);

    // The other way round, the clean run says it all.
    write(repo.path(), "lock", "changed\n");
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");
}

#[test]
fn a_report_ingested_before_the_commit_can_be_ingested_after_it() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "new.js", SOURCE);
    let report = bytes(&report(&["a.js", "new.js"]));
    succeeded(&repo.ingest(&report, &[]));
    let commit = commit_all(repo.path());

    let out = repo.ingest(&report, &[]);
    succeeded(&out);
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");

    let runs = repo.runs();
    assert_eq!(runs.len(), 2);
    assert!(!runs[1].metadata.dirty);
    assert_eq!(runs[1].metadata.commit, commit);
}

/// `--again` says that the engine ran again, so the changes that were undone don't matter.
#[test]
fn a_run_after_undoing_changes_is_stored_without_a_warning_if_the_engine_ran_again() {
    let repo = Repo::new(&["a.js", "helper.js"]);
    let report = bytes(&report(&["a.js"]));
    write(repo.path(), "helper.js", "changed\n");
    succeeded(&repo.ingest(&report, &[]));
    git(repo.path(), &["checkout", "-q", "helper.js"]);

    let out = repo.ingest(&report, &["--again"]);

    succeeded(&out);
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
}

#[test]
fn an_ephemeral_run_does_not_make_a_report_one_of_another_commit() {
    let repo = Repo::new(&["a.js", "lock", "other"]);
    let report = bytes(&report(&["a.js"]));
    write(repo.path(), "lock", "changed\n");
    write(repo.path(), "other", "changed\n");
    succeeded(&repo.ingest(&report, &[]));
    git(repo.path(), &["commit", "-q", "-m", "change", "other"]);

    // The tree is still dirty.
    succeeded(&repo.ingest(&report, &[]));
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");

    let runs = repo.runs();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| run.metadata.is_ephemeral()));
    assert_ne!(runs[0].metadata.commit, runs[1].metadata.commit);
}

/// A clean run does belong to its commit, so a report left over from it is refused as usual.
#[test]
fn a_report_left_over_from_a_clean_run_is_refused_on_a_dirty_tree() {
    let repo = Repo::new(&["a.js", "lock"]);
    let report = bytes(&report(&["a.js"]));
    succeeded(&repo.ingest(&report, &[]));
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    write(repo.path(), "lock", "changed\n");

    let error = failed(&repo.ingest(&report, &[]));

    assert!(error.contains("--again"), "{error}");
    assert_eq!(repo.runs().len(), 1);
}

#[test]
fn finds_the_run_directory_of_a_package() {
    let repo = Repo::new(&["packages/a/src/a.js"]);
    let report = bytes(&report(&["src/a.js"]));
    let mut with_root = serde_json::from_slice::<Value>(&report).unwrap();
    with_root["projectRoot"] = repo.path().join("packages/a").to_str().unwrap().into();

    // From `projectRoot`, from `--run-dir` and from the current directory.
    let summary = succeeded(&repo.ingest(&bytes(&with_root), &[]));
    succeeded(&repo.ingest(&report, &["--run-dir", "packages/a", "--again"]));
    succeeded(&repo.ingest_in("packages/a", &report, &["--again"], &[]));

    assert!(summary.contains("run dir:  packages/a"), "{summary}");
    let runs = repo.runs();
    assert_eq!(runs.len(), 3);
    for run in runs {
        assert_eq!(run.metadata.run_dir, "packages/a");
        assert!(!run.metadata.dirty);
    }
}

#[test]
fn a_project_root_of_another_machine_is_ignored() {
    let repo = Repo::new(&["a.js"]);
    let elsewhere = TempDir::new().unwrap();
    let mut report = report(&["a.js"]);
    report["projectRoot"] = elsewhere.path().to_str().unwrap().into();

    succeeded(&repo.ingest(&bytes(&report), &[]));

    assert_eq!(repo.only_run().metadata.run_dir, "");
}

/// The files of the report are the same in both work trees, so nothing else would tell.
#[test]
fn a_report_made_in_another_work_tree_is_refused() {
    let repo = Repo::new(&["a.js", "helper.js"]);
    let elsewhere = TempDir::new().unwrap();
    let linked = elsewhere.path().join("linked");
    let nested = repo.path().join("nested");
    for path in [&linked, &nested] {
        let path = path.to_str().unwrap();
        git(repo.path(), &["worktree", "add", "-q", "--detach", path]);
    }
    write(&linked, "helper.js", "// changed\n");
    let commit = commit_all(&linked);

    for path in [&linked, &nested] {
        let mut report = report(&["a.js"]);
        report["projectRoot"] = path.to_str().unwrap().into();
        let error = refused(&repo, &repo.ingest(&bytes(&report), &[]));
        assert!(
            error.contains("another work tree") && error.contains("--run-dir"),
            "{error}"
        );
        assert!(!error.contains(r"\\?\"), "{error}");
    }

    // The run directory decides, and with it the commit and the archive.
    let mut report = report(&["a.js"]);
    report["projectRoot"] = linked.to_str().unwrap().into();
    let report = bytes(&report);
    succeeded(&repo.ingest(&report, &["--run-dir", linked.to_str().unwrap()]));
    assert!(!repo.path().join(".mutrends").exists());
    let archive = Archive::in_work_tree(&linked);
    let ids = archive.runs().unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(archive.metadata(&ids[0]).unwrap().commit, commit);
    succeeded(&repo.ingest(&report, &["--run-dir", "."]));
    assert_eq!(repo.only_run().metadata.run_dir, "");
}

#[test]
fn a_wrong_run_directory_is_refused() {
    let repo = Repo::new(&["packages/a/src/a.js"]);
    let report = bytes(&report(&["src/a.js"]));

    let error = refused(&repo, &repo.ingest(&report, &[]));
    assert!(error.contains("is the run directory right?"), "{error}");
    // Windows' canonical paths have this.
    assert!(!error.contains(r"\\?\"), "{error}");

    let outside = TempDir::new().unwrap();
    let args = ["--run-dir", outside.path().to_str().unwrap()];
    let error = refused(&repo, &repo.ingest(&report, &args));
    assert!(error.contains("no git repository found"), "{error}");
    assert!(!error.contains(r"\\?\"), "{error}");
}

/// Windows limits most paths to 260 characters. The top of this work tree is shorter, its database
/// and the files in its archive are not.
#[test]
fn the_path_of_the_work_tree_may_be_long() {
    let repo = Repo::new(&["a.js"]);
    let parent = TempDir::new().unwrap();
    let length = parent.path().to_str().unwrap().len();
    // 240 with the separator, or more if the temporary directory already has a long path.
    let long = parent
        .path()
        .join("d".repeat(239_usize.saturating_sub(length).max(1)));
    fs::create_dir(&long).unwrap();
    // git has the same limit, so its files are elsewhere.
    let git_dir = TempDir::new().unwrap();
    let separate = ["init", "-q", "--separate-git-dir"];
    git(
        &long,
        &[&separate[..], &[git_dir.path().to_str().unwrap()]].concat(),
    );
    write(&long, "a.js", SOURCE);
    commit_all(&long);
    let long = long.to_str().unwrap();

    succeeded(&repo.ingest_in(long, &bytes(&report(&["a.js"])), &[], &[]));
    // The second one replaces a database.
    for _ in 0..2 {
        succeeded(&repo.mutrends(long, &["rebuild"]));
    }

    let archive = Archive::in_work_tree(&fs::canonicalize(long).unwrap());
    let ids = archive.runs().unwrap();
    assert_eq!(ids.len(), 1);
    assert!(archive.path(&ids[0]).to_str().unwrap().len() > 260);
    // Without the `\\?\` of a canonical path.
    let db = Path::new(long).join(".mutrends/history.db");
    assert!(db.exists());
    assert!(db.to_str().unwrap().len() > 260);
}

#[test]
fn a_report_of_other_code_is_refused() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "a.js", "export const add = 1;\n");
    commit_all(repo.path());

    let error = refused(&repo, &repo.ingest(&bytes(&report(&["a.js"])), &[]));

    assert!(error.contains("a.js differs"), "{error}");
}

#[test]
fn a_report_of_other_tests_is_refused() {
    let repo = Repo::new(&["a.js", "a.test.js"]);
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "a.test.js", SOURCE);
    let report = bytes(&report);

    write(repo.path(), "a.test.js", "// a better test\n");
    commit_all(repo.path());
    let error = refused(&repo, &repo.ingest(&report, &[]));
    assert!(error.contains("a.test.js differs"), "{error}");

    git(repo.path(), &["rm", "-q", "a.test.js"]);
    commit_all(repo.path());
    let error = refused(&repo, &repo.ingest(&report, &[]));
    assert!(error.contains("\"a.test.js\" is not in"), "{error}");
}

#[test]
fn a_run_with_an_untracked_test_file_is_ephemeral() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "new.test.js", SOURCE);
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "new.test.js", SOURCE);

    let summary = succeeded(&repo.ingest(&bytes(&report), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(summary.contains("report: new.test.js"), "{summary}");
}

#[test]
fn test_files_with_absolute_paths_are_checked_like_others() {
    let repo = Repo::new(&["a.js", "a.test.js"]);
    let root = fs::canonicalize(repo.path()).unwrap();
    let with_test = |path: &Path, source| {
        let mut report = report(&["a.js"]);
        add_test_file(&mut report, path.to_str().unwrap(), source);
        bytes(&report)
    };
    let tracked = root.join("a.test.js");

    let error = refused(&repo, &repo.ingest(&with_test(&tracked, "// old\n"), &[]));
    assert!(error.contains("a.test.js differs"), "{error}");
    let deleted = with_test(&root.join("gone/b.test.js"), SOURCE);
    let error = refused(&repo, &repo.ingest(&deleted, &[]));
    assert!(error.contains("b.test.js\" is not in"), "{error}");

    succeeded(&repo.ingest(&with_test(&tracked, SOURCE), &[]));
    write(repo.path(), "new.test.js", SOURCE);
    let summary = succeeded(&repo.ingest(&with_test(&root.join("new.test.js"), SOURCE), &[]));

    assert!(summary.contains("report: new.test.js"), "{summary}");
    let dirty: Vec<bool> = repo.runs().iter().map(|run| run.metadata.dirty).collect();
    assert_eq!(dirty, [false, true]);
}

/// Engines write `C:\…` or `C:/…`, not the `\\?\C:\…` of the test above.
#[cfg(windows)]
#[test]
fn an_absolute_test_path_may_be_spelled_as_engines_do_on_windows() {
    let repo = Repo::new(&["a.js", "a.test.js"]);
    let root = repo.path().to_str().unwrap();

    for separator in ["\\", "/"] {
        for (name, expected) in [
            ("a.test.js", "a.test.js differs"),
            ("gone/b.test.js", "b.test.js\" is not in"),
        ] {
            let path = format!("{root}/{name}").replace(['\\', '/'], separator);
            let mut report = report(&["a.js"]);
            add_test_file(&mut report, &path, "// old\n");
            // A path that isn't recognized is not compared, and the report would be stored.
            let error = refused(&repo, &repo.ingest(&bytes(&report), &[]));
            assert!(error.contains(expected), "{path}: {error}");
        }
    }
}

/// The engine may have been started through a symlink.
#[cfg(unix)]
#[test]
fn an_absolute_test_path_may_reach_the_work_tree_through_a_symlink() {
    let repo = Repo::new(&["a.js", "a.test.js"]);
    let elsewhere = TempDir::new().unwrap();
    let link = elsewhere.path().join("link");
    std::os::unix::fs::symlink(repo.path(), &link).unwrap();

    for (name, expected) in [
        ("a.test.js", "a.test.js differs"),
        ("gone/b.test.js", "b.test.js\" is not in"),
    ] {
        let mut report = report(&["a.js"]);
        add_test_file(&mut report, link.join(name).to_str().unwrap(), "// old\n");
        let error = refused(&repo, &repo.ingest(&bytes(&report), &[]));
        assert!(error.contains(expected), "{name}: {error}");
    }
}

/// Without the sources of the tests, nothing says whether the run used the untracked files.
#[test]
fn warns_about_untracked_files_if_the_report_lacks_test_sources() {
    let repo = Repo::new(&["a.js", "a.test.js"]);
    write(repo.path(), ".gitignore", "dist/\n");
    commit_all(repo.path());
    let warning = |report: &Value| {
        let out = repo.ingest(&bytes(report), &["--again"]);
        succeeded(&out);
        String::from_utf8(out.stderr).unwrap()
    };
    let no_tests = report(&["a.js"]);
    let mut no_source = report(&["a.js"]);
    add_test_file(&mut no_source, "a.test.js", SOURCE);
    no_source["testFiles"][""] = json!({ "tests": [] });
    let mut all_sources = report(&["a.js"]);
    add_test_file(&mut all_sources, "a.test.js", SOURCE);

    // The archive of the first run and ignored files are nothing to warn about.
    write(repo.path(), "dist/a.test.js", SOURCE);
    assert_eq!(warning(&no_tests), "");
    assert_eq!(warning(&no_tests), "");

    write(repo.path(), "new.test.js", SOURCE);
    for report in [&no_tests, &no_source] {
        let warning = warning(report);
        assert!(
            warning.starts_with("warning:") && warning.contains("new.test.js"),
            "{warning}"
        );
        assert!(!warning.contains("dist"), "{warning}");
    }
    assert_eq!(warning(&all_sources), "");
    assert!(repo.runs().iter().all(|run| !run.metadata.dirty));

    // An ephemeral run is for the local view only anyway.
    write(repo.path(), "a.test.js", "// changed\n");
    assert_eq!(warning(&no_tests), "");
}

/// The report has the source of these tests, but it isn't compared: they may be compiled from an
/// untracked file.
#[test]
fn warns_about_untracked_files_if_test_sources_are_not_compared() {
    for test in ["dist/new.test.js", "../new.test.js"] {
        let repo = Repo::new(&["a.js"]);
        write(repo.path(), ".gitignore", "dist/\n");
        commit_all(repo.path());
        write(repo.path(), "dist/new.test.js", SOURCE);
        let mut report = report(&["a.js"]);
        add_test_file(&mut report, test, SOURCE);
        let warning = || {
            let out = repo.ingest(&bytes(&report), &["--again"]);
            succeeded(&out);
            String::from_utf8(out.stderr).unwrap()
        };

        assert_eq!(warning(), "", "{test}");
        write(repo.path(), "new.test.ts", SOURCE);
        let warning = warning();
        assert!(
            warning.starts_with("warning:") && warning.contains("new.test.ts"),
            "{test}: {warning}"
        );
        assert!(repo.runs().iter().all(|run| !run.metadata.dirty));
    }
}

/// Compiled tests, tests the report has no source for, and tests outside the repository.
#[test]
fn test_files_that_cannot_belong_to_a_commit_are_not_compared() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), ".gitignore", "dist/\n");
    commit_all(repo.path());
    write(repo.path(), "dist/a.test.js", "// compiled again\n");
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "dist/a.test.js", SOURCE);
    add_test_file(&mut report, "dist/deleted.test.js", SOURCE);
    add_test_file(&mut report, "../a.test.js", SOURCE);
    report["testFiles"][""] = json!({ "tests": [] });

    succeeded(&repo.ingest(&bytes(&report), &[]));

    assert!(!repo.only_run().metadata.dirty);
}

#[test]
fn a_tracked_test_file_is_compared_even_if_a_gitignore_matches_it() {
    let repo = Repo::new(&["a.js", "dist/a.test.js"]);
    write(repo.path(), ".gitignore", "dist/\n");
    write(repo.path(), "dist/a.test.js", "// a better test\n");
    commit_all(repo.path());
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "dist/a.test.js", SOURCE);

    let error = refused(&repo, &repo.ingest(&bytes(&report), &[]));

    assert!(error.contains("dist/a.test.js differs"), "{error}");
}

#[test]
fn a_report_without_files_is_refused() {
    let repo = Repo::new(&["a.js"]);

    let error = refused(&repo, &repo.ingest(&bytes(&report(&[])), &[]));

    assert!(error.contains("no mutated files"), "{error}");
}

/// The run is stored by then, and a failure would make the caller store it again.
#[test]
fn a_summary_that_nobody_reads_does_not_fail_the_ingest() {
    let repo = Repo::new(&["a.js"]);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);

    let out = repo
        .command("", &bytes(&report(&["a.js"])), &[], &[])
        .stdout(writer)
        .output()
        .unwrap();

    succeeded(&out);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    repo.only_run();
}

#[cfg(target_os = "linux")]
#[test]
fn a_summary_that_cannot_be_written_is_only_a_warning() {
    let repo = Repo::new(&["a.js"]);
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();

    let out = repo
        .command("", &bytes(&report(&["a.js"])), &[], &[])
        .stdout(full)
        .output()
        .unwrap();

    succeeded(&out);
    let warning = String::from_utf8_lossy(&out.stderr);
    assert!(warning.starts_with("warning:"), "{warning}");
    repo.only_run();
}

#[test]
fn line_endings_of_the_checkout_do_not_matter() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "a.js", &SOURCE.replace('\n', "\r\n"));
    commit_all(repo.path());

    succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &[]));
}

#[test]
fn a_path_out_of_the_work_tree_is_refused() {
    let repo = Repo::new(&["a.js"]);

    for key in ["../a.js", "/a.js"] {
        let error = refused(&repo, &repo.ingest(&bytes(&report(&[key])), &[]));
        assert!(error.contains("leads out of the work tree"), "{error}");
    }
}

#[test]
fn an_invalid_report_is_refused() {
    let repo = Repo::new(&["a.js"]);

    let error = refused(&repo, &repo.ingest(b"{}", &[]));

    assert!(error.contains("invalid mutation testing report"), "{error}");
}

/// The reports StrykerJS wrote for the sample project, ingested for the sources they were
/// made from.
#[test]
fn ingests_the_stryker_fixtures() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stryker-sample");
    for (name, mode) in [
        ("full.json", Mode::Incremental),
        ("full-after.json", Mode::Full),
        ("incremental.json", Mode::Incremental),
        ("incremental-scoped.json", Mode::Incremental),
    ] {
        let report = fs::read(fixtures.join("reports").join(name)).unwrap();
        let parsed: Value = serde_json::from_slice(&report).unwrap();
        let repo = Repo::new(&["README.md"]);
        for files in ["files", "testFiles"] {
            for (path, file) in parsed[files].as_object().unwrap() {
                write(repo.path(), path, file["source"].as_str().unwrap());
            }
        }
        commit_all(repo.path());

        let summary = succeeded(&repo.ingest(&report, &[]));

        assert!(summary.contains("62 mutants in 2 files"), "{summary}");
        let run = repo.only_run();
        assert_eq!(run.report, report, "{name}");
        assert_eq!(run.metadata.mode, mode, "{name}");
        assert!(!run.metadata.dirty, "{name}");
    }
}

/// Sets the source of `file` in the report, and writes it to the work tree.
fn change(repo: &Repo, report: &mut Value, file: &str, source: &str) {
    write(repo.path(), file, source);
    report["files"][file]["source"] = source.into();
}

fn scoped(path: &str, lines: Option<&[(u32, u32)]>) -> ScopedFile {
    let lines = lines.map(|lines| {
        let lines = lines.iter();
        lines
            .map(|&(start, end)| LineRange { start, end })
            .collect()
    });
    ScopedFile {
        path: path.to_string(),
        lines,
    }
}

#[test]
fn a_base_gives_the_scope_of_the_run() {
    let repo = Repo::new(&["changed.js", "shorter.js", "same.js", "main-only.js"]);
    write(repo.path(), "shorter.js", &format!("{SOURCE}// gone\n"));
    commit_all(repo.path());
    git(repo.path(), &["checkout", "-q", "-b", "topic"]);
    let mut report = report(&["changed.js", "shorter.js", "same.js", "main-only.js"]);
    change(&repo, &mut report, "shorter.js", SOURCE);
    write(repo.path(), "added.js", SOURCE);
    report["files"]["added.js"] = report["files"]["same.js"].clone();
    commit_all(repo.path());
    // What only the base has is not part of the diff.
    git(repo.path(), &["checkout", "-q", "main"]);
    write(repo.path(), "main-only.js", &format!("{SOURCE}// main\n"));
    let main = commit_all(repo.path());
    git(repo.path(), &["checkout", "-q", "topic"]);
    // Uncommitted changes are.
    let source = format!("// new\n{SOURCE}// more\n// lines\n");
    change(&repo, &mut report, "changed.js", &source);

    let summary = succeeded(&repo.ingest(&bytes(&report), &["--base", "main"]));

    let metadata = repo.only_run().metadata;
    assert_eq!(metadata.mode, Mode::Diff);
    assert_eq!(
        metadata.scope.unwrap(),
        [
            scoped("added.js", None),
            scoped("changed.js", Some(&[(1, 1), (3, 4)])),
            scoped("shorter.js", Some(&[])),
        ]
    );
    let base = git(repo.path(), &["merge-base", "main", "topic"]);
    assert_ne!(base, main);
    let expected = format!("scope:    3 files changed since {}", &base[..12]);
    assert!(summary.contains(&expected), "{summary}");
    assert!(!summary.contains("reused"), "{summary}");
}

#[test]
fn the_scope_has_paths_from_the_top_of_the_work_tree() {
    let repo = Repo::new(&["packages/a/src/a.js"]);
    git(repo.path(), &["tag", "-a", "-m", "release", "v1"]);
    let mut report = report(&["src/a.js"]);
    let source = format!("{SOURCE}// more\n");
    write(repo.path(), "packages/a/src/a.js", &source);
    report["files"]["src/a.js"]["source"] = source.into();
    commit_all(repo.path());
    let report = bytes(&report);

    succeeded(&repo.ingest_in("packages/a", &report, &["--base", "v1"], &[]));

    let scope = repo.only_run().metadata.scope.unwrap();
    assert_eq!(scope, [scoped("packages/a/src/a.js", Some(&[(2, 2)]))]);
}

#[test]
fn a_base_with_an_incremental_report_counts_the_reused_results() {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["branch", "base"]);
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    let mut report = report(&["a.js"]);
    report["config"] = json!({ "incremental": true });

    // The mutant has no duration, so StrykerJS didn't test it again.
    let out = repo.ingest(&bytes(&report), &["--base", "base"]);

    let summary = succeeded(&out);
    assert!(summary.contains("incremental run"), "{summary}");
    assert!(
        summary.contains("reused:   1 result of an earlier run"),
        "{summary}"
    );
    assert!(summary.contains("scope:    0 files changed"), "{summary}");
    let metadata = repo.only_run().metadata;
    assert_eq!(metadata.mode, Mode::Incremental);
    assert_eq!(metadata.scope, Some(Vec::new()));
    let warning = String::from_utf8(out.stderr).unwrap();
    assert!(
        warning.contains("the scope of the run is empty"),
        "{warning}"
    );
    // The base is right: the commit only has another file.
    assert!(warning.contains("That is right if"), "{warning}");
}

#[test]
fn a_repeated_ingest_says_if_it_could_not_apply_the_base_or_the_mode() {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["branch", "base"]);
    let mut report = report(&["a.js"]);
    change(&repo, &mut report, "a.js", &format!("{SOURCE}// more\n"));
    commit_all(repo.path());
    let report = bytes(&report);
    let warning = |args: &[&str]| {
        let out = repo.ingest(&report, args);
        let summary = succeeded(&out);
        assert!(summary.contains("nothing stored"), "{args:?}: {summary}");
        String::from_utf8(out.stderr).unwrap()
    };
    succeeded(&repo.ingest(&report, &[]));

    assert_eq!(warning(&[]), "");
    assert_eq!(warning(&["--mode", "full"]), "");
    for args in [["--base", "base"], ["--mode", "diff"]] {
        let warning = warning(&args);
        assert!(
            warning.contains("a full run with no scope"),
            "{args:?}: {warning}"
        );
    }
    let error = failed(&repo.ingest(&report, &["--base", "nonsense"]));
    assert!(error.contains("\"nonsense\""), "{error}");
    assert_eq!(repo.runs().len(), 1);

    // Once there is a run like that, it is the one that counts.
    succeeded(&repo.ingest(&report, &["--base", "base", "--again"]));

    assert_eq!(warning(&["--base", "base"]), "");
    assert_eq!(warning(&["--mode", "diff"]), "");
    assert_eq!(warning(&[]), "");
    assert_eq!(repo.runs().len(), 2);
}

#[test]
fn a_full_run_cannot_have_a_base() {
    let repo = Repo::new(&["a.js"]);
    let args = ["--base", "main", "--mode", "full"];

    let out = repo.ingest(&bytes(&report(&["a.js"])), &args);

    let error = refused(&repo, &out);
    assert!(error.contains("a full run has no base"), "{error}");
}

#[test]
fn a_base_that_cannot_be_used_is_refused() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));

    let out = repo.ingest(&report, &["--base", "origin/main"]);

    let error = refused(&repo, &out);
    assert!(error.contains("\"origin/main\""), "{error}");
    assert!(error.contains("fetch"), "{error}");

    // A branch without a commit in common.
    git(repo.path(), &["checkout", "-q", "--orphan", "other"]);
    git(repo.path(), &["commit", "-q", "-m", "other"]);
    let out = repo.ingest(&report, &["--base", "main"]);

    let error = refused(&repo, &out);
    assert!(error.contains("no common ancestor"), "{error}");
}

#[test]
fn a_damaged_commit_is_not_taken_for_a_missing_common_ancestor() {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["branch", "base"]);
    write(repo.path(), "README.md", "read me\n");
    let damaged = commit_all(repo.path());
    write(repo.path(), "README.md", "read me again\n");
    commit_all(repo.path());
    let (directory, file) = damaged.split_at(2);
    let object = repo.path().join(".git/objects").join(directory).join(file);
    // Objects are read-only.
    fs::remove_file(&object).unwrap();
    fs::write(&object, "damaged").unwrap();

    let out = repo.ingest(&bytes(&report(&["a.js"])), &["--base", "base"]);

    let error = refused(&repo, &out);
    assert!(error.contains("reading the git repository"), "{error}");
    assert!(!error.contains("common ancestor"), "{error}");
}

#[test]
fn a_shallow_clone_needs_the_history_back_to_the_base() {
    let origin = Repo::new(&["a.js"]);
    git(origin.path(), &["branch", "base"]);
    write(origin.path(), "README.md", "read me\n");
    commit_all(origin.path());
    write(origin.path(), "README.md", "read me again\n");
    commit_all(origin.path());
    // A repository to clone into a directory of.
    let clone = Repo::new(&["outer.js"]);
    let url = format!("file://{}", origin.path().display());
    let into = clone.path().join("shallow");
    let into = into.to_str().unwrap();
    git(
        clone.path(),
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            "--no-single-branch",
            &url,
            into,
        ],
    );
    let report = bytes(&report(&["a.js"]));

    let out = clone.ingest_in("shallow", &report, &["--base", "origin/base"], &[]);

    let error = failed(&out);
    assert!(error.contains("no common ancestor"), "{error}");
    assert!(error.contains("shallow"), "{error}");
    assert!(!clone.path().join("shallow/.mutrends").exists());
}

/// Clones `origin` into the directory `clone` of `outer`, on `branch` and without the objects that
/// `filter` leaves out.
fn partial_clone(origin: &Repo, outer: &Repo, filter: &str, branch: &str) {
    git(origin.path(), &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", origin.path().display());
    let filter = format!("--filter={filter}");
    git(
        outer.path(),
        &["clone", "-q", &filter, "-b", branch, &url, "clone"],
    );
}

#[test]
fn a_partial_clone_needs_the_files_of_the_base() {
    let origin = Repo::new(&["src/a.js"]);
    git(origin.path(), &["checkout", "-q", "-b", "topic"]);
    let mut report = report(&["src/a.js"]);
    let source = format!("{SOURCE}// more\n");
    change(&origin, &mut report, "src/a.js", &source);
    commit_all(origin.path());
    let report = bytes(&report);
    let args = ["--base", "origin/main"];

    // Without the old files, and without the old directories either.
    for filter in ["blob:none", "tree:0"] {
        let outer = Repo::new(&["outer.js"]);
        partial_clone(&origin, &outer, filter, "topic");

        let error = failed(&outer.ingest_in("clone", &report, &args, &[]));

        assert!(error.contains("\"src/a.js\""), "{filter}: {error}");
        assert!(error.contains("partial clone"), "{filter}: {error}");
        let clone = outer.path().join("clone");
        assert!(!clone.join(".mutrends").exists(), "{filter}");

        // What the error says to do.
        let fetch = "git diff origin/main...HEAD";
        assert!(error.contains(fetch), "{filter}: {error}");
        git(&clone, &["diff", "origin/main...HEAD"]);

        succeeded(&outer.ingest_in("clone", &report, &args, &[]));

        let archive = Archive::in_work_tree(&clone);
        let run = archive.read(&archive.runs().unwrap()[0]).unwrap();
        let expected = [scoped("src/a.js", Some(&[(2, 2)]))];
        assert_eq!(run.metadata.scope.unwrap(), expected, "{filter}");
    }
}

#[test]
fn a_file_in_a_submodule_is_in_scope_as_a_whole() {
    let library = Repo::new(&["src/a.js"]);
    let repo = Repo::new(&["b.js"]);
    let url = format!("file://{}", library.path().display());
    let allow = "protocol.file.allow=always";
    git(
        repo.path(),
        &["-c", allow, "submodule", "--quiet", "add", &url, "lib"],
    );
    commit_all(repo.path());
    git(repo.path(), &["checkout", "-q", "-b", "topic"]);
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    let report = bytes(&report(&["b.js", "lib/src/a.js"]));

    let summary = succeeded(&repo.ingest(&report, &["--base", "main"]));

    // As without a base.
    assert!(summary.contains("Ephemeral"), "{summary}");
    let scope = repo.only_run().metadata.scope.unwrap();
    assert_eq!(scope, [scoped("lib/src/a.js", None)]);
}

const CSHARP: &str = "class A\n{\n    int F(int a) => a + 1;\n}\n";

/// A report as Stryker.NET writes it, made in `root`, with one mutant in the project `App` and one
/// in a file outside of it. `status` and `reason` are those of both.
fn stryker_net(root: &Path, status: &str, reason: &str) -> Vec<u8> {
    let file = json!({
        "language": "cs",
        "source": CSHARP,
        "mutants": [{
            "id": "0",
            "mutatorName": "Arithmetic mutation",
            "replacement": "a - 1",
            "location": {
                "start": { "line": 3, "column": 21 },
                "end": { "line": 3, "column": 26 }
            },
            "status": status,
            "statusReason": reason
        }]
    });
    let excluded = json!({
        "language": "none",
        "source": "File ignored by mutate filter",
        "mutants": []
    });
    let path = |path: &str| root.join(path).to_str().unwrap().to_string();
    let mut files = serde_json::Map::new();
    files.insert(path("App/A.cs"), file.clone());
    files.insert(path("Shared/B.cs"), file);
    files.insert(path("App/Excluded/C.cs"), excluded);
    bytes(&json!({
        "schemaVersion": "2",
        "projectRoot": path("App"),
        "files": files
    }))
}

/// A repository with the files of [`stryker_net`], and a test project.
fn csharp_repo() -> Repo {
    let repo = Repo::new(&["App.Tests/Tests.cs"]);
    for path in ["App/A.cs", "Shared/B.cs", "App/Excluded/C.cs"] {
        write(repo.path(), path, CSHARP);
    }
    commit_all(repo.path());
    repo
}

/// The status and the run that tested it of each mutant in the current state, by path.
fn current_state(repo: &Repo) -> Vec<(String, String, Option<i64>)> {
    succeeded(&repo.mutrends("", &["rebuild"]));
    let db = rusqlite::Connection::open(repo.path().join(".mutrends/history.db")).unwrap();
    let mut query = db
        .prepare(
            "SELECT path, c.status, tested_run_id FROM current_state c
             JOIN results r ON r.run_id = reported_run_id AND r.mutant_id = c.mutant_id
             JOIN files ON files.id = file_id ORDER BY path",
        )
        .unwrap();
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
    rows.unwrap().map(Result::unwrap).collect()
}

fn expected(status: &str, tested: Option<i64>) -> Vec<(String, String, Option<i64>)> {
    ["App/A.cs", "Shared/B.cs"]
        .map(|path| (path.to_string(), status.to_string(), tested))
        .to_vec()
}

#[test]
fn a_stryker_net_report_with_absolute_paths_is_ingested() {
    let repo = csharp_repo();
    let root = fs::canonicalize(repo.path()).unwrap();
    let report = stryker_net(&root, "Killed", "");
    let engine = ["--engine", "stryker.net"];

    // From the test project, where the engine runs.
    let summary = succeeded(&repo.ingest_in("App.Tests", &report, &engine, &[]));

    let run = repo.only_run();
    assert_eq!(run.report, report);
    assert_eq!(run.metadata.run_dir, "App");
    assert!(!run.metadata.dirty);
    assert!(
        summary.contains("report:   2 mutants in 2 files"),
        "{summary}"
    );
    assert_eq!(current_state(&repo), expected("Killed", Some(1)));

    // `--since` with nothing changed, on the next commit.
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    let report = stryker_net(&root, "Ignored", "Removed by since filter");

    let summary = succeeded(&repo.ingest_in("App.Tests", &report, &engine, &[]));

    assert!(summary.contains("statuses: 2 Pending"), "{summary}");
    assert_eq!(current_state(&repo), expected("Killed", Some(1)));
}

#[test]
fn mutants_that_only_since_left_out_were_never_tested() {
    let repo = csharp_repo();
    let root = fs::canonicalize(repo.path()).unwrap();
    let report = stryker_net(&root, "Ignored", "Removed by since filter");

    succeeded(&repo.ingest(&report, &["--engine", "stryker.net"]));

    assert_eq!(current_state(&repo), expected("Pending", None));
}

#[test]
fn a_stryker_net_report_from_another_machine_needs_the_project_directory() {
    let repo = csharp_repo();
    let report = stryker_net(Path::new("/ci/build"), "Killed", "");
    let engine = ["--engine", "stryker.net"];

    let error = refused(&repo, &repo.ingest(&report, &engine));
    assert!(error.contains("\"../Shared/B.cs\""), "{error}");
    assert!(error.contains("as --run-dir"), "{error}");

    let args = ["--engine", "stryker.net", "--run-dir", "App"];
    succeeded(&repo.ingest(&report, &args));

    assert_eq!(repo.only_run().metadata.run_dir, "App");
    assert_eq!(current_state(&repo), expected("Killed", Some(1)));
}
