//! Which mutants of the history are still there at the head, as far as git can tell. No SQL.
//!
//! See the section "Current state" in the module docs of the crate for the rules.

use std::collections::HashMap;

use mutrends_ingest::git::{Changes, Commits};
use mutrends_ingest::matching::{Mutants, Source, on_unchanged_lines};

/// Compares the files of the current state with the head.
pub(crate) struct Retirement<'a> {
    /// Without a repository, nothing is retired.
    commits: Option<&'a Commits>,
    /// The commit of the head.
    head: &'a str,
    /// What differs between a commit that reported a file and the head, by that commit, or why
    /// that is unknown.
    changes: HashMap<&'a str, Result<Changes, String>>,
}

impl<'a> Retirement<'a> {
    pub(crate) fn new(commits: Option<&'a Commits>, head: &'a str) -> Self {
        Self {
            commits,
            head,
            changes: HashMap::new(),
        }
    }

    /// Where the file is at the head that the commit `reported` had at `path`: `None` if it is
    /// deleted. If git can't tell, it counts as still there: [`Retirement::stays`] says why.
    pub(crate) fn path_at_head(&mut self, path: &str, reported: &'a str) -> Option<String> {
        let changes = match self.changes(reported) {
            Ok(Some(changes)) if lists(&changes.deleted, path) => changes,
            _ => return Some(path.to_string()),
        };
        renamed_to(changes, path).map(str::to_string)
    }

    /// Whether git shows that the file is deleted that `commit` had at `path`, but can't tell
    /// whether it was renamed.
    pub(crate) fn may_be_renamed(&mut self, path: &str, commit: &'a str) -> bool {
        matches!(self.changes(commit), Ok(Some(changes)) if lists(&changes.maybe_renamed, path))
    }

    /// What differs between the commit `reported` and the head. `None` if they are the same, or if
    /// there is no repository. If git can't tell, the error says why.
    fn changes(&mut self, reported: &'a str) -> Result<Option<&Changes>, String> {
        let (Some(commits), head) = (self.commits, self.head) else {
            return Ok(None);
        };
        if reported == head {
            return Ok(None);
        }
        let changes = self.changes.entry(reported).or_insert_with(|| {
            let changes = commits.changes(reported, head).map_err(|e| e.to_string())?;
            changes.ok_or_else(|| {
                format!(
                    "the repository doesn't have all of commit {reported} or {head}. A shallow \
                     clone needs more of the history"
                )
            })
        });
        changes.as_ref().map(Some).map_err(String::clone)
    }

    /// Whether each of the `mutants` of the file at `path` is still there at the head. They are as
    /// the commit `reported` had the file, according to its report. A renamed file is compared with
    /// the one at its new path.
    ///
    /// If git can't tell, the error says why.
    pub(crate) fn stays(
        &mut self,
        path: &str,
        reported: &'a str,
        mutants: &Mutants,
    ) -> Result<Vec<bool>, String> {
        let all = |stays| Ok(vec![stays; mutants.fingerprints.len()]);
        let head = self.head;
        let Some(commits) = self.commits else {
            return all(true);
        };
        let Some(changes) = self.changes(reported)? else {
            return all(true);
        };
        // Where the file is at the head.
        let now = if lists(&changes.deleted, path) {
            match renamed_to(changes, path) {
                Some(now) => now,
                None => return all(false),
            }
        } else if lists(&changes.modified, path) {
            path
        } else {
            return all(true);
        };

        let read = |commit: &str, path: &str| -> Result<Source, String> {
            let content = commits.file(commit, path).map_err(|e| e.to_string())?;
            let content = content.ok_or_else(|| {
                format!(
                    "it is no regular file in commit {commit}, or the repository doesn't have its \
                     content, as in a partial clone"
                )
            })?;
            Ok(Source::new(&String::from_utf8_lossy(&content)))
        };
        // Else its lines say nothing about those of the report, e.g. with Git LFS.
        if !read(reported, path)?.same_code(mutants.source) {
            return Err(format!(
                "its content in commit {reported} isn't the source of the report, as with Git LFS \
                 or another git filter"
            ));
        }
        Ok(on_unchanged_lines(mutants, &read(head, now)?))
    }
}

/// Whether the sorted `files` have the one at `path`.
fn lists(files: &[String], path: &str) -> bool {
    let found = files.binary_search_by(|file| file.as_str().cmp(path));
    found.is_ok()
}

/// The new path of the file that was at `path`, if it is renamed.
fn renamed_to<'a>(changes: &'a Changes, path: &str) -> Option<&'a str> {
    let renamed = &changes.renamed;
    let found = renamed.binary_search_by(|rename| rename.from.as_str().cmp(path));
    found.ok().map(|i| renamed[i].to.as_str())
}
