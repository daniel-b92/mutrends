//! What a run tested: the diff it covered, and which of its results it took over from an earlier
//! run.
//!
//! # Scope
//!
//! The scope of a run is stored with it ([`RunMetadata::scope`]). It is only known if the diff the
//! run covered is named (`--base`), and then has the files of the report that differ from where
//! `HEAD` branched off that commit (see [`crate::git`]):
//!
//! - A file that wasn't there is in scope as a whole.
//! - Else its lines that a line diff takes for new or changed are. A file that only lost lines is
//!   listed without any.
//!
//! The lines are those of the report's source, so uncommitted changes count. They end where the
//! lines of the report's locations do (see [`crate::locate`]), and line endings and a byte order
//! mark are no change.
//!
//! [`RunMetadata::scope`]: mutrends_archive::RunMetadata::scope
//!
//! # Reused results
//!
//! An incremental run takes results over from an earlier one. Those are no observations: they say
//! nothing about the code and tests of this run. [`Reuse`] tells them apart.
//!
//! **Stryker.NET** says so itself for each result (see `engine/stryker_net.rs`), whatever the mode
//! and the scope of the run are. For all other engines, a run is incremental if the report's options
//! say so or it was ingested as that. Other runs have no reused results.
//!
//! - **StrykerJS** has no field for it, but two side effects (see
//!   `fixtures/stryker-sample/README.md`): a result it carried over from outside the run's scope
//!   has a `relativeFileName`, and one it reused inside of it has no `duration`. The second one only
//!   counts for reports of StrykerJS 10.1 or newer, since older versions never write a `duration`.
//!   They say more than the scope: StrykerJS also tests mutants again whose tests changed, wherever
//!   they are.
//! - **Other engines:** a result is reused if its mutant has no line in the scope.
//!
//! # Known limitations
//!
//! - The scope is what `--base` says the engine was limited to. That is not checked against the
//!   engine's options.
//! - A renamed file is in scope as a whole, and so is one the run reaches through a symlink or one
//!   in a submodule. So is a file that a git filter changes on checkout, such as one in LFS.
//! - StrykerJS reports no `duration` for a mutant without coverage, fresh or not, so a reused
//!   `NoCoverage` counts as fresh. So do reused `CompileError`, `RuntimeError` and `Ignored`
//!   results inside the scope. Such a result can pass for a change of the mutant's status if
//!   another run tested the mutant since, but didn't update the incremental file it comes from.
//! - StrykerJS lets a test runner leave out the `duration`. All fresh `Killed` and `Survived`
//!   results of one that does count as reused. The result helper of StrykerJS's runner API always
//!   sets it.
//! - StrykerJS's side effects were checked with version 10.2.0. Another one may mark reused results
//!   in another way, or not at all.
//! - The results that StrykerJS before 10.1 reused inside the scope count as fresh. So do those of a
//!   report that doesn't name its version.
//! - For engines other than these two, a mutant outside the scope that was tested again counts as reused. That
//!   includes one whose code only lost lines, since the scope has no lines for a deletion, and one
//!   on lines that only the engine's own diff takes for changed. Without a scope, their reused
//!   results can't be told apart, and all count as fresh.
//! - A run of an engine other than these two whose report has no `incremental` option has to be
//!   ingested as incremental (`--mode incremental`). With `--base` alone it is a diff run, and all of its
//!   results count as fresh.

use std::collections::BTreeMap;

use gix::diff::blob::{Algorithm, Diff, InternedInput};
use mutrends_archive::{LineRange, Mode, ScopedFile};

use crate::locate::{line_starts, trim_line_end};
use crate::report::{Location, Mutant, MutantStatus, Report};

/// The scope of a run. `files` are those of its report: the path of each relative to the top of
/// the work tree, its content at the base if it was there, and the report's source.
pub(crate) fn scope<'a>(
    files: impl IntoIterator<Item = (String, Option<Vec<u8>>, &'a str)>,
) -> Vec<ScopedFile> {
    // By path, since two keys of a report can name the same file.
    let scope: BTreeMap<String, Option<Vec<LineRange>>> = files
        .into_iter()
        .filter_map(|(path, before, after)| {
            let lines = match before {
                None => None,
                Some(before) => Some(changed_lines(
                    &path,
                    &String::from_utf8_lossy(&before),
                    after,
                )?),
            };
            Some((path, lines))
        })
        .collect();
    scope
        .into_iter()
        .map(|(path, lines)| ScopedFile { path, lines })
        .collect()
}

/// The lines of `after` that are new or changed compared with `before`. `None` if the two have the
/// same lines.
///
/// They are nearly always those that `git diff --histogram` shows. If many lines repeat, the two can
/// pick different ones.
fn changed_lines(path: &str, before: &str, after: &str) -> Option<Vec<LineRange>> {
    let (before, after) = (lines(path, before), lines(path, after));
    if before == after {
        return None;
    }
    let mut input = InternedInput::default();
    input.update_before(before.into_iter());
    input.update_after(after.into_iter());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);

    let mut ranges: Vec<LineRange> = Vec::new();
    let added = (0..input.after.len() as u32).filter(|&line| diff.is_added(line));
    for line in added.map(|line| line + 1) {
        match ranges.last_mut() {
            Some(range) if range.end + 1 == line => range.end = line,
            _ => ranges.push(LineRange {
                start: line,
                end: line,
            }),
        }
    }
    Some(ranges)
}

/// The lines of a source without their ends, as report locations count them.
fn lines<'a>(path: &str, source: &'a str) -> Vec<&'a str> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let starts = line_starts(path, source);
    let ends = starts.iter().skip(1).copied().chain([source.len()]);
    let mut lines: Vec<&str> = starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| trim_line_end(path, &source[start..end]))
        .collect();
    // Nothing follows the end of the last line.
    if starts.last() == Some(&source.len()) {
        lines.pop();
    }
    lines
}

/// Tells the reused results of one run from the fresh ones, see the module docs.
#[derive(Debug)]
pub struct Reuse<'a> {
    incremental: bool,
    stryker: bool,
    /// Whether this version of StrykerJS writes the `duration` of fresh results.
    timed: bool,
    /// The scoped lines of each file in scope, `None` for all of them.
    scope: Option<BTreeMap<&'a str, Option<&'a [LineRange]>>>,
}

impl<'a> Reuse<'a> {
    /// For the run with this report, which was ingested with this mode and scope.
    pub fn of(report: &Report, mode: Mode, scope: Option<&'a [ScopedFile]>) -> Self {
        // By the report, not by the name the user gave the engine.
        let stryker = report
            .framework
            .as_ref()
            .filter(|framework| framework.name == "StrykerJS");
        Self {
            incremental: report.says_incremental() || mode == Mode::Incremental,
            stryker: stryker.is_some(),
            timed: stryker
                .and_then(|framework| framework.version.as_deref())
                .is_some_and(writes_durations),
            scope: scope.map(|files| {
                let files = files.iter();
                files
                    .map(|file| (file.path.as_str(), file.lines.as_deref()))
                    .collect()
            }),
        }
    }

    /// Whether the run took the result of `mutant` over from an earlier one. `path` is that of its
    /// file, relative to the top of the work tree.
    pub fn is_reused(&self, path: &str, mutant: &Mutant) -> bool {
        if let Some(reused) = mutant.reused {
            return reused;
        }
        if !self.incremental {
            return false;
        }
        if self.stryker {
            // Only these have a duration if they are fresh.
            let timed = self.timed
                && matches!(
                    mutant.status,
                    MutantStatus::Killed | MutantStatus::Survived | MutantStatus::Timeout
                );
            return mutant.relative_file_name.is_some() || (timed && mutant.duration.is_none());
        }
        let Some(scope) = &self.scope else {
            return false;
        };
        match scope.get(path) {
            None => true,
            Some(None) => false,
            Some(Some(lines)) => !overlaps(lines, mutant.location),
        }
    }
}

/// Whether this version of StrykerJS writes the `duration` of the mutants it tested: 10.1.1 was the
/// first one that was published and does.
fn writes_durations(version: &str) -> bool {
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let mut next = || parts.next().flatten();
    matches!((next(), next()), (Some(major), Some(minor)) if (major, minor) >= (10, 1))
}

/// Whether one of the lines of `location` is in one of the ranges.
fn overlaps(ranges: &[LineRange], location: Location) -> bool {
    let start = location.start.line.get();
    let mut end = location.end.line.get();
    // The end is exclusive: at the start of a line, nothing of that line is in it.
    if location.end.column.get() == 1 && end > start {
        end -= 1;
    }
    ranges
        .iter()
        .any(|range| range.start <= end && start <= range.end)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn ranges(ranges: &[(u32, u32)]) -> Vec<LineRange> {
        let ranges = ranges.iter();
        ranges
            .map(|&(start, end)| LineRange { start, end })
            .collect()
    }

    #[test]
    fn finds_the_new_and_changed_lines() {
        for (before, after, expected) in [
            ("a\nb\nc\n", "a\nb\nc\n", None),
            // Inserted, changed and appended.
            ("a\nb\n", "x\ny\na\nb\n", Some(vec![(1, 2)])),
            ("a\nb\nc\n", "a\nB\nc\nd\n", Some(vec![(2, 2), (4, 4)])),
            // Only deleted.
            ("a\nb\nc\n", "a\nc\n", Some(vec![])),
            ("", "a", Some(vec![(1, 1)])),
            // Line endings, byte order marks and the end of the last line are no change.
            ("a\nb\n", "\u{feff}a\r\nb", None),
            // A line ends where one of a report's locations does.
            ("a\u{2028}b\rc", "a\nb\nc", None),
            (
                "a\u{2028}b\u{2028}c",
                "a\u{2028}B\u{2028}c",
                Some(vec![(2, 2)]),
            ),
        ] {
            let expected = expected.map(|expected| ranges(&expected));
            assert_eq!(
                changed_lines("a.js", before, after),
                expected,
                "{before:?} {after:?}"
            );
        }
    }

    #[test]
    fn a_line_ends_where_the_language_of_the_file_ends_it() {
        // U+0085 is a line terminator of C#, but not of JavaScript.
        let (before, after) = ("a\u{85}b\u{85}c", "a\u{85}B\u{85}c");

        assert_eq!(
            changed_lines("A.cs", before, after),
            Some(ranges(&[(2, 2)]))
        );
        assert_eq!(
            changed_lines("a.js", before, after),
            Some(ranges(&[(1, 1)]))
        );
    }

    #[test]
    fn the_scope_has_the_files_that_differ() {
        let files = [
            ("same.js".to_string(), Some(b"a\n".to_vec()), "a\n"),
            ("new.js".to_string(), None, "a\n"),
            ("changed.js".to_string(), Some(b"a\n".to_vec()), "a\nb\n"),
            ("shorter.js".to_string(), Some(b"a\nb\n".to_vec()), "a\n"),
        ];

        let scope = scope(files);

        let expected = [
            ("changed.js", Some(ranges(&[(2, 2)]))),
            ("new.js", None),
            ("shorter.js", Some(vec![])),
        ];
        let expected = expected.map(|(path, lines)| ScopedFile {
            path: path.to_string(),
            lines,
        });
        assert_eq!(scope, expected);
    }

    /// A report of `framework` with one `Killed` mutant from `start` to `end`, without a duration.
    fn report(framework: &str, start: (u32, u32), end: (u32, u32)) -> Report {
        let report = json!({
            "schemaVersion": "2",
            "framework": { "name": framework, "version": "10.2.0" },
            "config": { "incremental": true },
            "files": { "a.js": { "language": "javascript", "source": "", "mutants": [{
                "id": "0",
                "mutatorName": "BlockStatement",
                "location": {
                    "start": { "line": start.0, "column": start.1 },
                    "end": { "line": end.0, "column": end.1 }
                },
                "status": "Killed"
            }] } }
        });
        Report::from_json(report.to_string().as_bytes()).unwrap()
    }

    fn reused(report: &Report, mode: Mode, scope: Option<&[ScopedFile]>) -> bool {
        Reuse::of(report, mode, scope).is_reused("a.js", &report.files["a.js"].mutants[0])
    }

    #[test]
    fn only_incremental_runs_reuse_results() {
        let mut report = report("StrykerJS", (1, 1), (1, 2));
        assert!(reused(&report, Mode::Full, None));

        report.config = None;

        assert!(!reused(&report, Mode::Full, None));
        assert!(!reused(&report, Mode::Diff, None));
        assert!(reused(&report, Mode::Incremental, None));
    }

    #[test]
    fn what_the_engine_says_about_a_result_wins() {
        let mut report = report("irradiate", (1, 1), (1, 2));
        let mut reused_as = |marked, mode| {
            report.files.get_mut("a.js").unwrap().mutants[0].reused = Some(marked);
            report.config = None;
            reused(&report, mode, Some(&[]))
        };

        assert!(reused_as(true, Mode::Full));
        // Outside the scope of an incremental run.
        assert!(!reused_as(false, Mode::Incremental));
    }

    #[test]
    fn stryker_marks_reused_results_itself() {
        let mut report = report("StrykerJS", (1, 1), (1, 2));
        let nothing = [];
        let mutant = |report: &mut Report, field: &str, value: Value| {
            let mut mutant = json!({
                "id": "0", "mutatorName": "m", "status": "Killed",
                "location": { "start": { "line": 1, "column": 1 }, "end": { "line": 1, "column": 2 } }
            });
            mutant[field] = value;
            report.files.get_mut("a.js").unwrap().mutants[0] =
                serde_json::from_value(mutant).unwrap();
        };

        // Outside the scope, but tested again.
        mutant(&mut report, "duration", 3.into());
        assert!(!reused(&report, Mode::Incremental, Some(&nothing)));
        // Carried over with its duration.
        mutant(&mut report, "relativeFileName", "a.js".into());
        assert!(reused(&report, Mode::Incremental, None));
        // Fresh ones without coverage have no duration either.
        mutant(&mut report, "status", "NoCoverage".into());
        assert!(!reused(&report, Mode::Incremental, None));
    }

    #[test]
    fn a_missing_duration_only_counts_if_the_version_writes_them() {
        let mut report = report("StrykerJS", (1, 1), (1, 2));
        for (version, expected) in [
            (Some("9.6.1"), false),
            (Some("10.0.0"), false),
            (Some("10.1.1"), true),
            (Some("10.2.0"), true),
            (Some("11.0.0-beta.1"), true),
            (Some("next"), false),
            (None, false),
        ] {
            report.framework.as_mut().unwrap().version = version.map(str::to_string);
            let mutant = &mut report.files.get_mut("a.js").unwrap().mutants[0];
            mutant.relative_file_name = None;
            assert_eq!(
                reused(&report, Mode::Incremental, None),
                expected,
                "{version:?}"
            );

            // The other marker is there in all versions.
            let mutant = &mut report.files.get_mut("a.js").unwrap().mutants[0];
            mutant.relative_file_name = Some("a.js".to_string());
            assert!(reused(&report, Mode::Incremental, None), "{version:?}");
        }
    }

    #[test]
    fn other_engines_reused_what_is_outside_the_scope() {
        // Lines 3 to 5: the end is at the start of line 6.
        let report = report("irradiate", (3, 5), (6, 1));
        let scope = |lines: Option<&[(u32, u32)]>| {
            [ScopedFile {
                path: "a.js".to_string(),
                lines: lines.map(ranges),
            }]
        };

        for (lines, expected) in [
            (None, false),
            (Some(&[(1, 2), (6, 9)][..]), true),
            (Some(&[(1, 3)]), false),
            (Some(&[(5, 5)]), false),
            (Some(&[]), true),
        ] {
            let scope = scope(lines);
            let found = reused(&report, Mode::Incremental, Some(&scope));
            assert_eq!(found, expected, "{lines:?}");
        }
        // Another file, and no scope at all.
        assert!(reused(&report, Mode::Incremental, Some(&[])));
        assert!(!reused(&report, Mode::Incremental, None));
    }
}
