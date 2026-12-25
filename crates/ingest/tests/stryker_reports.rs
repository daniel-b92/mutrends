//! Parses the real StrykerJS reports in `fixtures/stryker-sample`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mutrends_archive::Mode;
use mutrends_ingest::fingerprint::{MutantId, fingerprint_file};
use mutrends_ingest::locate::{MutatedNode, SourceFile};
use mutrends_ingest::matching::{Mutants, Source, match_files};
use mutrends_ingest::report::{FileResult, Mutant, MutantStatus, Report};
use mutrends_ingest::scope::Reuse;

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

/// The mutants of a report by ID, with the function and the original text of each.
///
/// The reports differ in the order of their mutants, so this is a map.
fn by_id(report: &Report) -> BTreeMap<MutantId, (String, String)> {
    let mut all = BTreeMap::new();
    for (path, file) in &report.files {
        let source = SourceFile::parse(path, &file.source).unwrap();
        let fingerprints = fingerprint_file(path, file).unwrap();
        for (mutant, fingerprint) in file.mutants.iter().zip(fingerprints) {
            let node = source.locate(mutant.location).unwrap();
            let function = node.function.unwrap_or_default();
            let description = format!("{path} {function}: {} {:?}", mutant.mutator_name, node.text);
            all.insert(fingerprint.id, (function, description));
        }
    }
    all
}

/// For each mutant of `after`, the position of its partner in `before`, another version of the file.
fn partners(path: &str, before: &FileResult, after: &FileResult) -> Vec<Option<usize>> {
    let sources = [before, after].map(|file| Source::new(&file.source));
    let fingerprints = [before, after].map(|file| fingerprint_file(path, file).unwrap());
    let [before, after] = [0, 1].map(|i| {
        let mutants = Mutants {
            source: &sources[i],
            fingerprints: &fingerprints[i],
        };
        BTreeMap::from([(path, mutants)])
    });
    let partners = &match_files(&before, &after, None)[path];
    partners
        .iter()
        .map(|partner| partner.map(|partner| partner.position))
        .collect()
}

#[test]
fn fingerprints_are_unique_within_a_file() {
    for name in FIXTURES {
        for (path, file) in &fixture(name).files {
            let fingerprints = fingerprint_file(path, file).unwrap();

            let ids: BTreeSet<_> = fingerprints.iter().map(|f| f.id).collect();

            assert_eq!(ids.len(), file.mutants.len(), "{name} {path}");
            // Matching a file with itself pairs every mutant with itself.
            let identity: Vec<_> = (0..file.mutants.len()).map(Some).collect();
            assert_eq!(partners(path, file, file), identity, "{name} {path}");
        }
    }
}

/// The engine's IDs differ between runs, and reused results look different. None of it may
/// matter: all reports of state B contain the same mutants.
#[test]
fn fingerprints_do_not_depend_on_the_run() {
    let expected = by_id(&fixture("full-after.json"));

    assert_eq!(expected.len(), 62);
    for name in ["incremental.json", "incremental-scoped.json"] {
        assert_eq!(by_id(&fixture(name)), expected, "{name}");
    }
}

/// `changes.patch` inserts a line at the top of `pricing.js`, which moves every mutant in it,
/// and rewrites the return expression of `applyDiscount`.
#[test]
fn only_the_mutants_of_changed_code_get_new_fingerprints() {
    let before = by_id(&fixture("full.json"));
    let after = by_id(&fixture("full-after.json"));

    let gone: Vec<_> = before.keys().filter(|id| !after.contains_key(id)).collect();
    let new: Vec<_> = after.keys().filter(|id| !before.contains_key(id)).collect();

    // The block of the function holds the changed line, so it changed as well.
    assert_eq!((gone.len(), new.len()), (4, 4));
    for id in gone {
        assert_eq!(before[id].0, "applyDiscount", "{}", before[id].1);
    }
    for id in new {
        assert_eq!(after[id].0, "applyDiscount", "{}", after[id].1);
    }
}

/// Renaming `sizeLabel` gives its mutants new IDs, but those on the other lines still match their old
/// selves. The new name is as long as the old one, so the locations still fit.
#[test]
fn renaming_a_function_only_loses_the_matches_on_the_line_with_its_name() {
    let report = fixture("full.json");
    let file = &report.files["src/pricing.js"];
    let mut renamed = file.clone();
    renamed.source = file.source.replace("sizeLabel", "labelSize");

    let before = fingerprint_file("src/pricing.js", file).unwrap();
    let after = fingerprint_file("src/pricing.js", &renamed).unwrap();

    let lines: Vec<&str> = file.source.lines().collect();
    let expected: Vec<_> = file
        .mutants
        .iter()
        .enumerate()
        .map(|(i, mutant)| {
            let line = lines[mutant.location.start.line.get() as usize - 1];
            (!line.contains("sizeLabel")).then_some(i)
        })
        .collect();
    // Only the body of the function starts there.
    assert_eq!(expected.iter().filter(|m| m.is_none()).count(), 1);
    assert_eq!(partners("src/pricing.js", file, &renamed), expected);

    let source = SourceFile::parse("src/pricing.js", &file.source).unwrap();
    let mut in_size_label = 0;
    for ((mutant, before), after) in file.mutants.iter().zip(&before).zip(&after) {
        let function = source.locate(mutant.location).unwrap().function;
        assert_eq!(before.fuzzy_key, after.fuzzy_key);
        let renamed = function.as_deref() == Some("sizeLabel");
        assert_eq!(before.id != after.id, renamed, "{function:?}");
        in_size_label += usize::from(renamed);
    }
    assert!(in_size_label > 0);
}

#[test]
fn tells_reused_results_from_fresh_ones() {
    // As the README of the fixtures counts them. The incremental run reused 53 results, 7 of them
    // without coverage, which can't be told from fresh ones. The scoped one carried 47 over from
    // outside its scope and reused 11 inside of it.
    for (name, expected) in [
        ("full.json", 0),
        ("full-after.json", 0),
        ("incremental.json", 46),
        ("incremental-scoped.json", 58),
    ] {
        let report = fixture(name);
        let reuse = Reuse::of(&report, Mode::Full, None);

        let reused = report
            .files
            .iter()
            .flat_map(|(path, file)| file.mutants.iter().map(move |mutant| (path, mutant)))
            .filter(|(path, mutant)| reuse.is_reused(path, mutant))
            .count();

        assert_eq!(reused, expected, "{name}");
    }
}

#[test]
fn fresh_results_agree_with_a_full_run_of_the_same_code() {
    let reference = fixture("full-after.json");
    let key = |path: &str, mutant: &Mutant| {
        let location = mutant.location;
        format!(
            "{path} {:?} {:?} {} {:?}",
            location.start, location.end, mutant.mutator_name, mutant.replacement
        )
    };
    let expected: BTreeMap<String, MutantStatus> = reference
        .files
        .iter()
        .flat_map(|(path, file)| file.mutants.iter().map(move |mutant| (path, mutant)))
        .map(|(path, mutant)| (key(path, mutant), mutant.status))
        .collect();

    // The reports of the incremental runs have results that are out of date.
    for (name, expected_stale) in [("incremental.json", 2), ("incremental-scoped.json", 3)] {
        let report = fixture(name);
        let reuse = Reuse::of(&report, Mode::Incremental, None);

        let mut stale = 0;
        for (path, file) in &report.files {
            for mutant in &file.mutants {
                if mutant.status != expected[&key(path, mutant)] {
                    assert!(
                        reuse.is_reused(path, mutant),
                        "{name}: {}",
                        key(path, mutant)
                    );
                    stale += 1;
                }
            }
        }
        assert_eq!(stale, expected_stale, "{name}");
    }
}
