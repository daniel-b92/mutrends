//! Matches the mutants of two reports of the same project, as the stability test (task 5 of the
//! roadmap) needs.
//!
//! ```text
//! cargo run --release --example match_reports -- BEFORE.json AFTER.json [DIFF]
//! ```
//!
//! The reports' keys must be relative to the repository root. Mutants in a file that only one
//! report has (added, deleted, renamed or moved) cannot match, so they are counted apart.
//!
//! `DIFF` is optional: the output of
//!
//! ```text
//! git diff --histogram -U0 --inter-hunk-context=0 --src-prefix=a/ --dst-prefix=b/ --no-renames \
//!     BEFORE AFTER
//! ```
//!
//! With it, the mutants that stay unmatched are split into those inside a changed hunk, which are
//! expected, and those outside every hunk, which are listed one by one: each of them is worth a
//! look. Without `--histogram`, git can take other lines for unchanged than `match_files` does. With
//! it, that is rare, but still possible if many lines repeat. The options after `-U0` override the
//! user's git config: joined hunks would count the unchanged lines between them as changed, and
//! paths need their prefixes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::process::ExitCode;

use mutrends_ingest::fingerprint::{Fingerprint, fingerprint_file};
use mutrends_ingest::matching::{Mutants, Source, match_files};
use mutrends_ingest::report::{FileResult, Mutant, Report};

const USAGE: &str = "usage: match_reports BEFORE.json AFTER.json [DIFF]
       DIFF: output of `git diff --histogram -U0 --inter-hunk-context=0 \
--src-prefix=a/ --dst-prefix=b/ --no-renames BEFORE AFTER`";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (before, after, diff) = match args.as_slice() {
        [before, after] => (before, after, None),
        [before, after, diff] => (before, after, Some(diff)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let before = read_report(before);
    let after = read_report(after);
    let diff =
        diff.map(|path| std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}")));
    let hunks = diff.as_deref().map(parse_diff);

    let mut totals = Totals::default();
    let mut misses_outside = Vec::new();
    let paths: BTreeSet<&String> = before.files.keys().chain(after.files.keys()).collect();
    for path in paths {
        let old = before.files.get(path);
        let new = after.files.get(path);
        let old_fp = old.map(|file| fingerprints(path, file)).unwrap_or_default();
        let new_fp = new.map(|file| fingerprints(path, file)).unwrap_or_default();
        totals.before += old_fp.len();
        totals.after += new_fp.len();
        if old.is_none() || new.is_none() {
            totals.only_before += old_fp.len();
            totals.only_after += new_fp.len();
            continue;
        }
        let (old, new) = (old.unwrap(), new.unwrap());

        let matches = matches(path, (old, &old_fp), (new, &new_fp));
        let mut taken = vec![false; old_fp.len()];
        for (j, matched) in matches.iter().enumerate() {
            match *matched {
                Some(i) => {
                    taken[i] = true;
                    if old_fp[i].id == new_fp[j].id {
                        totals.same_id += 1;
                    } else {
                        totals.other_id += 1;
                    }
                }
                None => totals.added += 1,
            }
        }
        totals.removed += taken.iter().filter(|&&t| !t).count();

        // How often would following the `id` alone disagree with the matches?
        let old_by_id: HashMap<_, _> = old_fp.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        for (j, f) in new_fp.iter().enumerate() {
            if old_by_id.get(&f.id).copied() != matches[j] && old_by_id.contains_key(&f.id) {
                totals.id_disagrees += 1;
            }
        }

        let Some(hunks) = &hunks else { continue };
        let file_hunks = hunks.get(path.as_str());
        let mut check = |side: Side, file: &FileResult, index: usize| {
            let mutant = &file.mutants[index];
            let ranges = file_hunks.map(|h| match side {
                Side::Removed => &h.old,
                Side::Added => &h.new,
            });
            if ranges.is_some_and(|ranges| touches(ranges, mutant)) {
                match side {
                    Side::Removed => totals.removed_inside += 1,
                    Side::Added => totals.added_inside += 1,
                }
            } else {
                misses_outside.push(describe(side, path, file, mutant));
            }
        };
        for (i, _) in taken.iter().enumerate().filter(|(_, t)| !**t) {
            check(Side::Removed, old, i);
        }
        for (j, _) in matches.iter().enumerate().filter(|(_, m)| m.is_none()) {
            check(Side::Added, new, j);
        }
    }

    totals.print(hunks.is_some(), misses_outside.len());
    for miss in &misses_outside {
        println!("{miss}");
    }
    ExitCode::SUCCESS
}

/// For each mutant of the new file, the position of its partner in the old one.
fn matches(
    path: &str,
    old: (&FileResult, &[Fingerprint]),
    new: (&FileResult, &[Fingerprint]),
) -> Vec<Option<usize>> {
    let sources = [old, new].map(|(file, _)| Source::new(&file.source));
    let mutants = |source, fingerprints| {
        let mutants = Mutants {
            source,
            fingerprints,
        };
        BTreeMap::from([(path, mutants)])
    };
    let (before, after) = (mutants(&sources[0], old.1), mutants(&sources[1], new.1));
    let found = match_files(&before, &after, None).remove(path);
    let found = found.expect("the partners of each file after").into_iter();
    found
        .map(|partner| partner.map(|partner| partner.position))
        .collect()
}

fn read_report(path: &str) -> Report {
    let json = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    Report::from_json(&json).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn fingerprints(path: &str, file: &FileResult) -> Vec<Fingerprint> {
    fingerprint_file(path, file).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[derive(Default)]
struct Totals {
    before: usize,
    after: usize,
    same_id: usize,
    other_id: usize,
    removed: usize,
    added: usize,
    /// Mutants in a file that only the old report has: deleted, renamed or moved.
    only_before: usize,
    /// Mutants in a file that only the new report has: added, renamed or moved.
    only_after: usize,
    id_disagrees: usize,
    removed_inside: usize,
    added_inside: usize,
}

impl Totals {
    fn print(&self, with_hunks: bool, outside: usize) {
        let matched = self.same_id + self.other_id;
        let percent = |n: usize, of: usize| {
            if of == 0 {
                100.0
            } else {
                100.0 * n as f64 / of as f64
            }
        };
        println!("mutants before:              {}", self.before);
        println!("mutants after:               {}", self.after);
        println!(
            "matched:                     {matched} ({:.2}% of before, {:.2}% of after)",
            percent(matched, self.before),
            percent(matched, self.after)
        );
        println!("  with the same id:          {}", self.same_id);
        println!("  with another id:           {}", self.other_id);
        println!("removed (in both files):     {}", self.removed);
        println!("added (in both files):       {}", self.added);
        // The path is part of the fingerprint, so only files at the same path can match: this
        // rate is the one that tells whether the fingerprints are good.
        println!(
            "matched at the same path:    {:.2}% of before, {:.2}% of after",
            percent(matched, self.before - self.only_before),
            percent(matched, self.after - self.only_after)
        );
        println!("in a file only before:       {}", self.only_before);
        println!("in a file only after:        {}", self.only_after);
        println!("id alone would differ:       {}", self.id_disagrees);
        if with_hunks {
            println!("removed inside a hunk:       {}", self.removed_inside);
            println!("added inside a hunk:         {}", self.added_inside);
            println!("unmatched outside the hunks: {outside}");
        }
    }
}

#[derive(Clone, Copy)]
enum Side {
    Removed,
    Added,
}

fn describe(side: Side, path: &str, file: &FileResult, mutant: &Mutant) -> String {
    let start = mutant.location.start;
    let line = file
        .source
        .lines()
        .nth(start.line.get() as usize - 1)
        .unwrap_or_default()
        .trim();
    let line: String = line.chars().take(100).collect();
    let side = match side {
        Side::Removed => "removed",
        Side::Added => "added",
    };
    format!(
        "{side} {path}:{}:{} {} -> {:?}\n    {line}",
        start.line,
        start.column,
        mutant.mutator_name,
        mutant.replacement.as_deref().unwrap_or("")
    )
}

/// The changed line ranges of one file, as `(start, count)` on each side.
#[derive(Default)]
struct FileHunks {
    old: Vec<(u32, u32)>,
    new: Vec<(u32, u32)>,
}

/// Parses the hunk headers of the `git diff` in the docs of this example, keyed by path.
fn parse_diff(diff: &str) -> BTreeMap<&str, FileHunks> {
    let mut files: BTreeMap<&str, FileHunks> = BTreeMap::new();
    let mut old_path = None;
    let mut current = None;
    // How many old and new lines of the hunk are left. They can look like headers.
    let (mut old_left, mut new_left) = (0u32, 0u32);
    for line in diff.lines() {
        if old_left > 0 || new_left > 0 {
            let (old, new) = match line.bytes().next() {
                Some(b'-') => (1, 0),
                Some(b'+') => (0, 1),
                // `\ No newline at end of file` doesn't count.
                Some(b'\\') => (0, 0),
                // Without `--inter-hunk-context=0`, git can join close hunks despite `-U0`. The
                // unchanged lines between them are on both sides.
                _ => (1, 1),
            };
            old_left = old_left.saturating_sub(old);
            new_left = new_left.saturating_sub(new);
        } else if let Some(path) = line.strip_prefix("--- ") {
            old_path = strip_side(path, "a/");
        } else if let Some(path) = line.strip_prefix("+++ ") {
            // A deleted file only has an old path, an added one only a new one.
            current = strip_side(path, "b/").or(old_path);
        } else if let Some(header) = line.strip_prefix("@@ ") {
            let Some((old, new)) = parse_hunk_header(header) else {
                continue;
            };
            (old_left, new_left) = (old.1, new.1);
            let Some(path) = current else {
                continue;
            };
            let hunks = files.entry(path).or_default();
            hunks.old.push(old);
            hunks.new.push(new);
        }
    }
    files
}

/// The path in a `---` or `+++` line without the prefix of its side, or `None` if the file doesn't
/// exist there.
///
/// Another prefix is an error (`diff.noprefix`, `diff.mnemonicPrefix`): without its hunks, all
/// unmatched mutants of the file would count as outside of them.
fn strip_side<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let stripped = path.strip_prefix(prefix);
    // Quoted paths are not supported.
    assert!(
        stripped.is_some() || path == "/dev/null" || path.starts_with('"'),
        "the path {path:?} in the diff doesn't start with {prefix:?}\n{USAGE}"
    );
    stripped
}

/// Parses `-a,b +c,d @@ ...`, where a missing count means 1.
fn parse_hunk_header(header: &str) -> Option<((u32, u32), (u32, u32))> {
    let mut parts = header.split_whitespace();
    let range = |part: &str| -> Option<(u32, u32)> {
        let (start, count) = part.split_once(',').unwrap_or((part, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    let old = range(parts.next()?.strip_prefix('-')?)?;
    let new = range(parts.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// Whether a hunk changes a line of the mutant, or inserts or deletes lines inside it.
fn touches(ranges: &[(u32, u32)], mutant: &Mutant) -> bool {
    let first = mutant.location.start.line.get();
    let last = mutant.location.end.line.get();
    ranges.iter().any(|&(start, count)| {
        if count == 0 {
            // Lines were inserted or deleted right after line `start`.
            first <= start && start < last
        } else {
            start <= last && first < start + count
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_lines_that_look_like_headers_are_no_headers() {
        let diff = "\
diff --git a/a.js b/a.js
index 1111111..2222222 100644
--- a/a.js
+++ b/a.js
@@ -2 +2 @@ function f() {
--- i;
+++ i;
@@ -5,2 +4,0 @@ function f() {
-@@ -1 +1 @@
--- a/c.js
@@ -9 +7 @@ function f() {
-old
\\ No newline at end of file
+++ b/c.js
\\ No newline at end of file
diff --git a/b.js b/b.js
deleted file mode 100644
index 3333333..0000000
--- a/b.js
+++ /dev/null
@@ -1 +0,0 @@
-b();
";

        let files = parse_diff(diff);

        let hunks: Vec<_> = files
            .iter()
            .map(|(path, hunks)| (*path, hunks.old.as_slice(), hunks.new.as_slice()))
            .collect();
        assert_eq!(
            hunks,
            [
                (
                    "a.js",
                    &[(2, 1), (5, 2), (9, 1)][..],
                    &[(2, 1), (4, 0), (7, 1)][..]
                ),
                ("b.js", &[(1, 1)][..], &[(0, 0)][..]),
            ]
        );
    }

    #[test]
    fn headers_after_unchanged_lines_are_found() {
        // The second unchanged line is empty, with `diff.suppressBlankEmpty`.
        let diff = "\
--- a/a.js
+++ b/a.js
@@ -2,4 +2,4 @@
-a();
+b();
 same();

-c();
+d();
@@ -10 +10 @@
-e();
+f();
--- a/b.js
+++ b/b.js
@@ -1 +1 @@
-g();
+h();
";

        let files = parse_diff(diff);

        assert_eq!(files["a.js"].old, [(2, 4), (10, 1)]);
        assert_eq!(files["a.js"].new, [(2, 4), (10, 1)]);
        assert_eq!(files["b.js"].old, [(1, 1)]);
    }

    #[test]
    #[should_panic(expected = r#"the path "a.js" in the diff doesn't start with "a/""#)]
    fn paths_without_prefix_are_an_error() {
        parse_diff("--- a.js\n+++ a.js\n@@ -1 +1 @@\n-a();\n+b();\n");
    }
}
