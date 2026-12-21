//! The mutation-testing-elements report format, schema versions 1 and 2.
//!
//! Only the parts mutrends uses are modelled. Unknown fields are ignored: engines add their
//! own, and the archive keeps the raw report, so nothing is lost.
//!
//! An optional field that is absent (or `null`) is `None`. That is not the same as an empty
//! list: `killed_by: None` means the engine said nothing about which tests killed the mutant.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use serde::Deserialize;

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
    pub fn from_json(json: &[u8]) -> Result<Self, ReportError> {
        // Check the version on its own first: a report in a newer format should be rejected
        // for its version, not for whichever field happens to have changed.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Header {
            schema_version: String,
        }

        let Header { schema_version } = serde_json::from_slice(json)?;
        let major = schema_version.split('.').next().unwrap_or_default();
        if !SUPPORTED_MAJOR_VERSIONS.contains(&major) {
            return Err(ReportError::UnsupportedSchemaVersion(schema_version));
        }
        Ok(serde_json::from_slice(json)?)
    }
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
}

/// The outcome of a mutant, as the engine reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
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
/// The schema does not say in which unit columns are counted.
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
