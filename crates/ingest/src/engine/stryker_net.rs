//! Stryker.NET, checked with version 5.2.0 (see `fixtures/stryker-net-sample/README.md`).
//!
//! Its reports name no engine. They are told by their C# files and the missing `framework`, so any C#
//! report without one is read like this.
//!
//! - **Paths** of mutated files are absolute. They become relative to the `projectRoot`, which is
//!   the directory of the mutated project, or that of the solution for several projects, and not the
//!   directory Stryker.NET ran in. A file can be outside of it. A path that can't be made relative
//!   stays as it is, and so does every path of a report without a `projectRoot`.
//! - **Excluded files.** A file that `--mutate` excludes as a whole can be in the report with the
//!   language `none`, a text in place of its source and no mutants. It is left out.
//! - **`--since`** reports the mutants it didn't test as `Ignored`, with the reason "Removed by since
//!   filter". They become `Pending`: they say nothing about the mutant. Any other reason is one of a
//!   mutant that really is ignored.
//! - **Reused results** are those of `--with-baseline` with the reason "Result based on previous
//!   run". All others are fresh, so the scope of the run doesn't matter: `--since` tests all mutants
//!   of a changed file, and those whose tests changed, wherever they are.

use std::collections::BTreeMap;
use std::mem;

use crate::report::{MutantStatus, Report};

const SINCE_FILTERED: &str = "Removed by since filter";
const FROM_BASELINE: &str = "Result based on previous run";

/// Whether Stryker.NET wrote this report.
pub(super) fn wrote(report: &Report) -> bool {
    report.framework.is_none() && report.files.values().any(|file| file.language == "cs")
}

pub(super) fn adapt(report: &mut Report) {
    report
        .files
        .retain(|_, file| file.language != "none" || !file.mutants.is_empty());

    for mutant in report.files.values_mut().flat_map(|file| &mut file.mutants) {
        let reason = mutant.status_reason.as_deref();
        mutant.reused = Some(reason == Some(FROM_BASELINE));
        if mutant.status == MutantStatus::Ignored && reason == Some(SINCE_FILTERED) {
            mutant.status = MutantStatus::Pending;
        }
    }

    let Some(root) = &report.project_root else {
        return;
    };
    let mut files = BTreeMap::new();
    for (key, file) in mem::take(&mut report.files) {
        // Two files never become one: the second keeps its own path.
        let path = relative_to(root, &key).filter(|path| !files.contains_key(path));
        files.insert(path.unwrap_or(key), file);
    }
    report.files = files;
}

/// The path `file` relative to the directory `root`, with `/` as separator. Both are absolute paths
/// of the machine the engine ran on, which may have another kind of paths than this one.
///
/// `None` if one of them isn't absolute, or if they are on different drives.
fn relative_to(root: &str, file: &str) -> Option<String> {
    let (root_drive, root) = parts(root)?;
    let (drive, file) = parts(file)?;
    // The case of a drive letter doesn't matter.
    if root_drive.map(|d| d.to_ascii_lowercase()) != drive.map(|d| d.to_ascii_lowercase()) {
        return None;
    }
    let common = root.iter().zip(&file).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..", root.len() - common);
    let path: Vec<&str> = up.chain(file[common..].iter().copied()).collect();
    (!path.is_empty()).then(|| path.join("/"))
}

/// The drive letter and the names of an absolute path, without `.` and `..`. `None` for a relative
/// one, and for one that leads above its root.
fn parts(path: &str) -> Option<(Option<char>, Vec<&str>)> {
    const SEPARATORS: [char; 2] = ['/', '\\'];
    let mut chars = path.chars();
    let (drive, rest) = match (chars.next(), chars.next()) {
        (Some(drive), Some(':')) if drive.is_ascii_alphabetic() => (Some(drive), chars.as_str()),
        _ => (None, path),
    };
    if !rest.starts_with(SEPARATORS) {
        return None;
    }
    let mut parts = Vec::new();
    for part in rest.split(SEPARATORS) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some((drive, parts))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use MutantStatus::{Ignored, Killed, Pending};

    #[test]
    fn makes_paths_relative_to_a_directory() {
        for (root, file, expected) in [
            ("/work/src/App", "/work/src/App/A.cs", Some("A.cs")),
            ("/work/src/App/", "/work/src/App/b/A.cs", Some("b/A.cs")),
            (
                "/work/src/App",
                "/work/src/Shared/A.cs",
                Some("../Shared/A.cs"),
            ),
            ("/work/src/App", "/work/A.cs", Some("../../A.cs")),
            ("/work/src/App", "/work/src/App/b/../A.cs", Some("A.cs")),
            (r"C:\work\App", r"C:\work\App\b\A.cs", Some("b/A.cs")),
            (r"C:\work\App", r"c:\work\App\A.cs", Some("A.cs")),
            (r"C:\work\App", r"D:\work\App\A.cs", None),
            (r"C:\work\App", "/work/App/A.cs", None),
            ("/work", "src/A.cs", None),
            ("work", "/work/A.cs", None),
            ("/work", "C:A.cs", None),
            ("/work", "/../A.cs", None),
            ("/work", "/work", None),
        ] {
            assert_eq!(
                relative_to(root, file).as_deref(),
                expected,
                "{root:?} {file:?}"
            );
        }
    }

    fn mutant(status: &str, reason: Option<&str>) -> Value {
        json!({
            "id": "0",
            "mutatorName": "Arithmetic mutation",
            "location": { "start": { "line": 1, "column": 1 }, "end": { "line": 1, "column": 2 } },
            "status": status,
            "statusReason": reason
        })
    }

    fn file(language: &str, mutants: &[Value]) -> Value {
        json!({ "language": language, "source": "", "mutants": mutants })
    }

    /// A report as Stryker.NET writes it.
    fn report(files: Value) -> Value {
        json!({ "schemaVersion": "2", "projectRoot": "/work/App", "files": files })
    }

    fn parse(report: &Value) -> Report {
        Report::from_json(report.to_string().as_bytes()).unwrap()
    }

    fn results(report: &Report) -> Vec<(MutantStatus, Option<bool>)> {
        let mutants = report.files.values().flat_map(|file| &file.mutants);
        mutants.map(|m| (m.status, m.reused)).collect()
    }

    #[test]
    fn what_since_left_out_is_pending_and_only_the_baseline_is_reused() {
        let mutants = [
            mutant("Ignored", Some(SINCE_FILTERED)),
            mutant("Ignored", Some("Removed by mutate filter")),
            mutant("Killed", Some("Mutant changed compared to target commit")),
            mutant("Killed", Some(FROM_BASELINE)),
            mutant(
                "Killed",
                Some("Result based on previous run was inconclusive"),
            ),
            mutant("Killed", None),
        ];

        let report = parse(&report(json!({ "/work/App/A.cs": file("cs", &mutants) })));

        assert_eq!(
            results(&report),
            [
                (Pending, Some(false)),
                (Ignored, Some(false)),
                (Killed, Some(false)),
                (Killed, Some(true)),
                (Killed, Some(false)),
                (Killed, Some(false)),
            ]
        );
    }

    #[test]
    fn leaves_out_excluded_files_and_makes_the_other_paths_relative() {
        let report = parse(&report(json!({
            "/work/App/A.cs": file("cs", &[]),
            "/work/App/b/Excluded.cs": file("none", &[]),
            "/work/Shared/B.cs": file("cs", &[]),
        })));

        let paths: Vec<&str> = report.files.keys().map(String::as_str).collect();
        assert_eq!(paths, ["../Shared/B.cs", "A.cs"]);
    }

    #[test]
    fn two_files_never_become_one() {
        let report = parse(&report(json!({
            "/work/App/A.cs": file("cs", &[]),
            "/work/App/./A.cs": file("cs", &[]),
        })));

        let paths: Vec<&str> = report.files.keys().map(String::as_str).collect();
        assert_eq!(paths, ["/work/App/A.cs", "A.cs"]);
    }

    #[test]
    fn the_reports_of_other_engines_stay_as_they_are() {
        let mutants = [mutant("Ignored", Some(SINCE_FILTERED))];
        let mut of_stryker_js =
            report(json!({ "/work/App/a.cs": file("cs", &mutants), "x": file("none", &[]) }));
        of_stryker_js["framework"] = json!({ "name": "StrykerJS" });
        let javascript = report(json!({ "/work/App/a.js": file("javascript", &mutants) }));

        for (json, files) in [(of_stryker_js, 2), (javascript, 1)] {
            let report = parse(&json);

            assert_eq!(report.files.len(), files);
            assert_eq!(results(&report), [(Ignored, None)]);
            assert!(report.files.keys().any(|key| key.starts_with('/')));
        }
    }
}
