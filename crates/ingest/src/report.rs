//! The mutation-testing-elements report format, schema versions 1 and 2.
//!
//! Only the parts mutrends uses are modelled. Unknown fields are ignored: engines add their
//! own, and the archive keeps the raw report, so nothing is lost.
//!
//! An optional field that is absent (or `null`) is `None`. That is not the same as an empty
//! list: `killed_by: None` means the engine said nothing about which tests killed the mutant.
//!
//! A parsed report is not always just what the JSON says: what differs between engines is made the
//! same, see `engine.rs`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

use serde::Deserialize;

use crate::engine;

const SUPPORTED_MAJOR_VERSIONS: [&str; 2] = ["1", "2"];

/// Why a report could not be parsed.
#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("unsupported report schema version {0:?} (supported: 1.x and 2.x)")]
    UnsupportedSchemaVersion(String),
    #[error("invalid mutation testing report: {0}")]
    Json(#[from] serde_json::Error),
}

/// One run of a mutation testing engine.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub schema_version: String,
    /// Mutated files, keyed by their path.
    pub files: BTreeMap<String, FileResult>,
    /// Test files, keyed by path or class name.
    pub test_files: Option<BTreeMap<String, TestFile>>,
    pub framework: Option<Framework>,
    /// The engine's options for this run, in its own format.
    pub config: Option<serde_json::Map<String, serde_json::Value>>,
    pub project_root: Option<String>,
}

impl Report {
    /// Parses a JSON report.
    ///
    /// Lone surrogates, which a Rust string cannot hold, become U+FFFD.
    pub fn from_json(json: &[u8]) -> Result<Self, ReportError> {
        // Check the version on its own first: a report in a newer format should be rejected
        // for its version, not for whichever field happens to have changed.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Header {
            schema_version: String,
        }

        let json = replace_lone_surrogates(json);
        let Header { schema_version } = serde_json::from_slice(&json)?;
        let major = schema_version.split('.').next().unwrap_or_default();
        if !SUPPORTED_MAJOR_VERSIONS.contains(&major) {
            return Err(ReportError::UnsupportedSchemaVersion(schema_version));
        }
        let mut report = serde_json::from_slice(&json)?;
        engine::adapt(&mut report);
        Ok(report)
    }

    /// Whether the report's options have `incremental`, as StrykerJS's do for an incremental run.
    pub fn says_incremental(&self) -> bool {
        let incremental = self.config.as_ref().and_then(|c| c.get("incremental"));
        incremental.and_then(serde_json::Value::as_bool) == Some(true)
    }
}

/// Replaces every `\uXXXX` escape that is half of a surrogate pair with `\ufffd`.
///
/// JavaScript strings may contain such halves, for example when a message was cut in the middle
/// of an emoji. `JSON.stringify` writes them as escapes, which serde_json rejects.
fn replace_lone_surrogates(json: &[u8]) -> Cow<'_, [u8]> {
    let mut json = Cow::Borrowed(json);
    let mut i = 0;
    while i < json.len() {
        if json[i] != b'\\' {
            i += 1;
            continue;
        }
        i += match unicode_escape(&json[i..]) {
            Some(0xD800..=0xDBFF)
                if matches!(unicode_escape(&json[i + 6..]), Some(0xDC00..=0xDFFF)) =>
            {
                12
            }
            Some(0xD800..=0xDFFF) => {
                json.to_mut()[i..i + 6].copy_from_slice(br"\ufffd");
                6
            }
            Some(_) => 6,
            // Skip the escaped character too: in `\\ud800`, the second backslash starts no escape.
            None => 2,
        };
    }
    json
}

/// The code unit of the `\uXXXX` escape at the start of `json`, if there is one.
fn unicode_escape(json: &[u8]) -> Option<u16> {
    let digits = json.strip_prefix(br"\u")?.get(..4)?;
    digits.iter().try_fold(0, |unit, &digit| {
        let digit = char::from(digit).to_digit(16)?;
        Some(unit << 4 | digit as u16)
    })
}

/// A mutated file.
#[derive(Debug, Clone, Deserialize)]
pub struct FileResult {
    pub language: String,
    /// The original source, without mutations. Mutant locations refer to it.
    pub source: String,
    pub mutants: Vec<Mutant>,
}

/// The result of a single mutant.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mutant {
    /// The engine's ID. Not stable between runs, so never use it to identify a mutant in the
    /// history. Within one report, it can be any string.
    pub id: String,
    pub mutator_name: String,
    pub replacement: Option<String>,
    pub description: Option<String>,
    pub location: Location,
    pub status: MutantStatus,
    pub status_reason: Option<String>,
    /// IDs of the tests in [`Report::test_files`] that ran the mutated code.
    pub covered_by: Option<Vec<String>>,
    /// IDs of the tests that killed the mutant.
    pub killed_by: Option<Vec<String>>,
    /// Time to test this mutant, in milliseconds.
    pub duration: Option<f64>,
    /// Not part of the schema. StrykerJS sets it on results carried over from an earlier run,
    /// see `fixtures/stryker-sample/README.md`.
    pub relative_file_name: Option<String>,
    /// Whether the run took the result over from an earlier one, for an engine that says so for
    /// each result. Not a field of the format.
    #[serde(skip)]
    pub reused: Option<bool>,
}

/// The outcome of a mutant, as the engine reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
pub enum MutantStatus {
    Killed,
    Survived,
    NoCoverage,
    CompileError,
    RuntimeError,
    Timeout,
    Ignored,
    Pending,
}

/// A range in a source file. The start is inclusive, the end exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Location {
    pub start: Position,
    pub end: Position,
}

/// Line and column, both starting at 1.
///
/// The schema does not say in which unit columns are counted, see [`crate::locate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Position {
    pub line: NonZeroU32,
    pub column: NonZeroU32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TestFile {
    pub source: Option<String>,
    pub tests: Vec<TestDefinition>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TestDefinition {
    pub id: String,
    pub name: String,
    pub location: Option<OpenEndLocation>,
}

/// Like [`Location`], but the end may be unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct OpenEndLocation {
    pub start: Position,
    pub end: Option<Position>,
}

/// The engine that wrote the report.
#[derive(Debug, Clone, Deserialize)]
pub struct Framework {
    pub name: String,
    pub version: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// A report with the required fields only.
    fn minimal() -> Value {
        json!({
            "schemaVersion": "2",
            "files": {
                "src/a.js": {
                    "language": "javascript",
                    "source": "a + b",
                    "mutants": [{
                        "id": "1",
                        "mutatorName": "ArithmeticOperator",
                        "location": {
                            "start": { "line": 1, "column": 1 },
                            "end": { "line": 1, "column": 6 }
                        },
                        "status": "Survived"
                    }]
                }
            }
        })
    }

    fn parse(report: &Value) -> Result<Report, ReportError> {
        Report::from_json(report.to_string().as_bytes())
    }

    fn only_mutant(report: &Report) -> &Mutant {
        &report.files["src/a.js"].mutants[0]
    }

    #[test]
    fn missing_optional_fields_are_none() {
        let report = parse(&minimal()).unwrap();

        assert!(report.test_files.is_none());
        assert!(report.framework.is_none());
        assert!(report.config.is_none());
        assert!(report.project_root.is_none());

        let mutant = only_mutant(&report);
        assert!(mutant.replacement.is_none());
        assert!(mutant.description.is_none());
        assert!(mutant.status_reason.is_none());
        assert!(mutant.covered_by.is_none());
        assert!(mutant.killed_by.is_none());
        assert!(mutant.duration.is_none());
        assert!(mutant.relative_file_name.is_none());
    }

    #[test]
    fn null_is_treated_as_missing() {
        let mut json = minimal();
        json["testFiles"] = Value::Null;
        json["framework"] = Value::Null;
        json["files"]["src/a.js"]["mutants"][0]["killedBy"] = Value::Null;

        let report = parse(&json).unwrap();

        assert!(report.test_files.is_none());
        assert!(report.framework.is_none());
        assert!(only_mutant(&report).killed_by.is_none());
    }

    #[test]
    fn empty_list_differs_from_missing_list() {
        let mut json = minimal();
        json["files"]["src/a.js"]["mutants"][0]["killedBy"] = json!([]);

        let report = parse(&json).unwrap();

        assert_eq!(only_mutant(&report).killed_by, Some(Vec::new()));
    }

    #[test]
    fn reads_optional_text_and_open_ended_test_locations() {
        let mut json = minimal();
        json["files"]["src/a.js"]["mutants"][0]["description"] = "Replaced + with -".into();
        json["testFiles"] = json!({
            "test/a.test.js": {
                "tests": [
                    { "id": "1", "name": "open", "location": {
                        "start": { "line": 2, "column": 3 }
                    } },
                    { "id": "2", "name": "closed", "location": {
                        "start": { "line": 5, "column": 3 },
                        "end": { "line": 7, "column": 4 }
                    } }
                ]
            }
        });

        let report = parse(&json).unwrap();

        let description = only_mutant(&report).description.as_deref();
        assert_eq!(description, Some("Replaced + with -"));

        let tests = &report.test_files.as_ref().unwrap()["test/a.test.js"].tests;
        let open = tests[0].location.unwrap();
        assert_eq!((open.start.line.get(), open.start.column.get()), (2, 3));
        assert!(open.end.is_none());
        let end = tests[1].location.unwrap().end.unwrap();
        assert_eq!((end.line.get(), end.column.get()), (7, 4));
    }

    #[test]
    fn lone_surrogates_are_replaced() {
        for (escaped, expected) in [
            (r"cut \ud83d", "cut \u{fffd}"),
            (r"\uDE00 cut", "\u{fffd} cut"),
            // Only the first of the three is alone.
            (r"\ud83d\ud83d\ude00", "\u{fffd}😀"),
            (r"\ud83d\n", "\u{fffd}\n"),
            // Not surrogates, or not even escapes.
            (r"\u00e9 \ud7ff \ue000", "é \u{d7ff} \u{e000}"),
            (r"'\\ud800'", r"'\ud800'"),
            (r"\\\ud800", "\\\u{fffd}"),
        ] {
            let mut json = minimal();
            json["config"] = json!({ "title": "PLACEHOLDER" });
            json["files"]["src/a.js"]["mutants"][0]["statusReason"] = "PLACEHOLDER".into();
            let json = json.to_string().replace("PLACEHOLDER", escaped);

            let report = Report::from_json(json.as_bytes()).unwrap();

            let reason = only_mutant(&report).status_reason.as_deref();
            assert_eq!(reason, Some(expected), "{escaped}");
            assert_eq!(report.config.unwrap()["title"], expected, "{escaped}");
        }
    }

    #[test]
    fn truncated_escapes_are_rejected() {
        for json in [
            r#"{"a":"\"#,
            r#"{"a":"\u"#,
            r#"{"a":"\ud8"#,
            r#"{"a":"\ud800"#,
        ] {
            let error = Report::from_json(json.as_bytes()).unwrap_err();

            assert!(matches!(error, ReportError::Json(_)), "{json}: {error}");
        }
    }

    #[test]
    fn unknown_fields_are_ignored_and_ids_are_free_text() {
        let id = "src/a.js@1:0-1:5\nArithmeticOperator: a - b";
        let mut json = minimal();
        json["somethingNew"] = json!({ "nested": true });
        json["files"]["src/a.js"]["mutants"][0]["id"] = id.into();
        json["files"]["src/a.js"]["mutants"][0]["somethingNew"] = 1.into();

        let report = parse(&json).unwrap();

        assert_eq!(only_mutant(&report).id, id);
    }

    #[test]
    fn accepts_schema_versions_1_and_2() {
        for version in ["1", "1.0", "1.7", "2", "2.0.0"] {
            let mut json = minimal();
            json["schemaVersion"] = version.into();

            let report = parse(&json).unwrap();

            assert_eq!(report.schema_version, version);
        }
    }

    #[test]
    fn rejects_other_schema_versions() {
        for version in ["", "0.9", "3", "10.0", "v1"] {
            // The unknown layout of `files` must not hide the real problem.
            let json = json!({ "schemaVersion": version, "files": [] });

            let error = parse(&json).unwrap_err();

            assert!(
                matches!(&error, ReportError::UnsupportedSchemaVersion(v) if v == version),
                "{version:?}: {error}"
            );
        }
    }

    #[test]
    fn rejects_invalid_reports() {
        let without = |field: &str| {
            let mut json = minimal();
            json.as_object_mut().unwrap().remove(field);
            json
        };
        let with_mutant_field = |field: &str, value: Value| {
            let mut json = minimal();
            json["files"]["src/a.js"]["mutants"][0][field] = value;
            json
        };
        let zero_column = json!({
            "start": { "line": 1, "column": 0 },
            "end": { "line": 1, "column": 6 }
        });

        for json in [
            without("schemaVersion"),
            without("files"),
            with_mutant_field("status", "Vanished".into()),
            with_mutant_field("location", Value::Null),
            with_mutant_field("location", zero_column),
        ] {
            let error = parse(&json).unwrap_err();

            assert!(matches!(error, ReportError::Json(_)), "{json}: {error}");
        }
    }

    #[test]
    fn rejects_text_that_is_not_json() {
        let error = Report::from_json(b"<html></html>").unwrap_err();

        assert!(matches!(error, ReportError::Json(_)), "{error}");
    }
}
