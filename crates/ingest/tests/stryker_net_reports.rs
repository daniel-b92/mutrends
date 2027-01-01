//! Parses the real Stryker.NET reports in `fixtures/stryker-net-sample`.

use std::path::Path;

use mutrends_archive::Mode;
use mutrends_ingest::fingerprint::fingerprint_file;
use mutrends_ingest::report::{Mutant, MutantStatus, Report};
use mutrends_ingest::scope::Reuse;

fn fixture(name: &str) -> Report {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/stryker-net-sample/reports")
        .join(name);
    let json = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Report::from_json(&json).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn mutants(report: &Report) -> impl Iterator<Item = &Mutant> {
    report.files.values().flat_map(|file| &file.mutants)
}

fn paths(report: &Report) -> Vec<&str> {
    report.files.keys().map(String::as_str).collect()
}

fn count(report: &Report, status: MutantStatus) -> usize {
    mutants(report).filter(|m| m.status == status).count()
}

/// The results that count as reused, also without knowing the mode and the scope of the run.
fn reused(report: &Report) -> usize {
    let reuse = Reuse::of(report, Mode::Full, None);
    let files = report.files.iter();
    files
        .flat_map(|(path, file)| file.mutants.iter().map(move |mutant| (path, mutant)))
        .filter(|(path, mutant)| reuse.is_reused(path, mutant))
        .count()
}

#[test]
fn paths_are_relative_to_the_project_and_every_mutant_has_a_fingerprint() {
    for (name, mutants_in_report) in [("full.json", 23), ("since.json", 16), ("baseline.json", 23)]
    {
        let report = fixture(name);

        assert_eq!(report.project_root.as_deref(), Some("/work/sample/src/App"));
        assert_eq!(mutants(&report).count(), mutants_in_report, "{name}");
        for (path, file) in &report.files {
            let fingerprints = fingerprint_file(&format!("src/App/{path}"), file)
                .unwrap_or_else(|e| panic!("{name} {path}: {e}"));
            assert_eq!(fingerprints.len(), file.mutants.len(), "{name} {path}");
        }
    }
}

#[test]
fn a_full_run_has_only_fresh_results() {
    let report = fixture("full.json");

    assert_eq!(
        paths(&report),
        ["Limits.cs", "Pricing/Discount.cs", "Text/Labels.cs"]
    );
    assert_eq!(count(&report, MutantStatus::Pending), 0);
    assert_eq!(count(&report, MutantStatus::Ignored), 5);
    assert_eq!(reused(&report), 0);
}

#[test]
fn what_since_left_out_is_not_tested_and_excluded_files_are_left_out() {
    let report = fixture("since.json");

    // Without `Text/Labels.cs`, which `--mutate` excluded.
    assert_eq!(paths(&report), ["Limits.cs", "Pricing/Discount.cs"]);
    assert_eq!(count(&report, MutantStatus::Pending), 13);
    // One that really is ignored.
    assert_eq!(count(&report, MutantStatus::Ignored), 1);
    assert_eq!(reused(&report), 0);
}

#[test]
fn only_results_of_the_baseline_are_reused() {
    let report = fixture("baseline.json");

    assert_eq!(reused(&report), 4);
    assert_eq!(count(&report, MutantStatus::Pending), 10);
}
