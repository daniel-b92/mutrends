//! Parses the real StrykerJS reports in `fixtures/stryker-sample`.

use std::collections::BTreeSet;
use std::path::Path;

use mutrends_ingest::locate::{MutatedNode, SourceFile};
use mutrends_ingest::report::{Mutant, MutantStatus, Report};

const FIXTURES: [&str; 4] = [
    "full.json",
    "full-after.json",
    "incremental.json",
    "incremental-scoped.json",
];

fn fixture(name: &str) -> Report {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/stryker-sample/reports")
        .join(name);
    let json = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Report::from_json(&json).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn mutants(report: &Report) -> impl Iterator<Item = &Mutant> {
    report.files.values().flat_map(|file| &file.mutants)
}

#[test]
fn parses_every_fixture() {
    for name in FIXTURES {
        let report = fixture(name);

        let framework = report.framework.as_ref().unwrap();
        assert_eq!(framework.name, "StrykerJS", "{name}");
        assert_eq!(framework.version.as_deref(), Some("10.2.0"), "{name}");
        assert_eq!(mutants(&report).count(), 62, "{name}");
        assert!(report.test_files.is_some(), "{name}");
        assert!(report.config.is_some(), "{name}");
    }
}

#[test]
fn keeps_the_details_of_a_full_run() {
    let report = fixture("full.json");

    assert_eq!(report.files["src/cart.ts"].language, "typescript");
    assert!(report.files["src/pricing.js"].source.contains("sizeLabel"));
    assert!(report.project_root.is_some());

    let killed = mutants(&report)
        .find(|m| m.status == MutantStatus::Killed)
        .unwrap();
    assert!(killed.replacement.is_some());
    assert!(killed.duration.is_some());
    assert!(killed.status_reason.is_some());
    assert!(killed.killed_by.as_ref().is_some_and(|ids| !ids.is_empty()));
    assert!(
        killed
            .covered_by
            .as_ref()
            .is_some_and(|ids| !ids.is_empty())
    );

    let mut tests = report
        .test_files
        .iter()
        .flatten()
        .flat_map(|(_, f)| &f.tests);
    assert!(tests.all(|test| test.location.is_some()));

    // Every test reference can be resolved.
    let test_ids: Vec<&str> = report
        .test_files
        .iter()
        .flatten()
        .flat_map(|(_, file)| &file.tests)
        .map(|test| test.id.as_str())
        .collect();
    for mutant in mutants(&report) {
        let references = mutant.killed_by.iter().chain(&mutant.covered_by).flatten();
        for id in references {
            assert!(test_ids.contains(&id.as_str()), "unknown test {id}");
        }
    }
}

/// The markers of reused results described in the fixture notes must survive parsing.
#[test]
fn keeps_the_markers_of_reused_results() {
    let incremental = fixture("incremental.json");
    let without_duration = mutants(&incremental).filter(|m| m.duration.is_none());
    assert_eq!(without_duration.count(), 53);

    let scoped = fixture("incremental-scoped.json");
    let carried_over = mutants(&scoped).filter(|m| m.relative_file_name.is_some());
    assert_eq!(carried_over.count(), 47);
}

#[test]
fn every_mutant_is_exactly_one_node() {
    for name in FIXTURES {
        for (path, file) in &fixture(name).files {
            let source = SourceFile::parse(path, &file.source).unwrap();
            for mutant in &file.mutants {
                let node = source.locate(mutant.location).unwrap();

                assert_eq!(node.node_range, node.range, "{name} {path}: {node:?}");
            }
        }
    }
}

#[test]
fn finds_the_enclosing_functions() {
    let report = fixture("full.json");

    let mut functions = BTreeSet::new();
    for (path, file) in &report.files {
        let source = SourceFile::parse(path, &file.source).unwrap();
        for mutant in &file.mutants {
            functions.extend(source.locate(mutant.location).unwrap().function);
        }
    }

    let expected = [
        // The initializer of a field.
        "Cart",
        "Cart.add",
        "Cart.isEmpty",
        "Cart.names",
        "applyDiscount",
        "countPositive",
        "describe",
        "shippingCost",
        "sizeLabel",
        "subtotal",
    ];
    assert_eq!(functions, expected.map(String::from).into());
}

/// All mutants of one function in `src/pricing.js`.
fn in_function<'a>(
    source: &SourceFile<'a>,
    mutants: &[Mutant],
    name: &str,
) -> Vec<MutatedNode<'a>> {
    mutants
        .iter()
        .map(|mutant| source.locate(mutant.location).unwrap())
        .filter(|node| node.function.as_deref() == Some(name))
        .collect()
}

#[test]
fn counts_columns_after_non_ascii_text() {
    let report = fixture("full.json");
    let file = &report.files["src/pricing.js"];
    let source = SourceFile::parse("src/pricing.js", &file.source).unwrap();

    let texts: BTreeSet<&str> = in_function(&source, &file.mutants, "sizeLabel")
        .iter()
        .map(|node| node.text)
        // Leave out the function body.
        .filter(|text| !text.starts_with('{'))
        .collect();

    let expected = ["\"Größe 👕: \"", "\"groß\"", "\"klein\"", "size > 40"];
    assert_eq!(texts, expected.into());
}

/// Task 4 has to tell these apart by their position in the function.
#[test]
fn identical_mutants_differ_only_in_range() {
    let report = fixture("full.json");
    let file = &report.files["src/pricing.js"];
    let source = SourceFile::parse("src/pricing.js", &file.source).unwrap();

    let conditions: BTreeSet<usize> = in_function(&source, &file.mutants, "countPositive")
        .iter()
        .filter(|node| node.text == "value > 0")
        .map(|node| node.range.start)
        .collect();

    assert_eq!(conditions.len(), 2);
}
