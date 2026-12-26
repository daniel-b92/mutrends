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

    /// Whether each of the `mutants` of the file at `path` is still there at the head. They are as
    /// the commit `reported` had the file, according to its report.
    ///
    /// If git can't tell, the error says why.
    pub(crate) fn stays(
        &mut self,
        path: &str,
        reported: &'a str,
        mutants: &Mutants,
    ) -> Result<Vec<bool>, String> {
        let all = |stays| Ok(vec![stays; mutants.fingerprints.len()]);
        let Some(commits) = self.commits else {
            return all(true);
        };
        let head = self.head;
        if reported == head {
            return all(true);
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
        let changes = changes.as_ref().map_err(String::clone)?;
        let lists = |files: &[String]| files.binary_search_by(|file| file.as_str().cmp(path));
        if lists(&changes.deleted).is_ok() {
            return all(false);
        }
        if lists(&changes.modified).is_err() {
            return all(true);
        }

        let read = |commit: &str| -> Result<Source, String> {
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
        if !read(reported)?.same_code(mutants.source) {
            return Err(format!(
                "its content in commit {reported} isn't the source of the report, as with Git LFS \
                 or another git filter"
            ));
        }
        Ok(on_unchanged_lines(mutants, &read(head)?))
    }
}
