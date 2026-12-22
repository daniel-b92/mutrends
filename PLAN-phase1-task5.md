# Phase 1, task 5: ID stability test – choice of repository and plan

## Recommendation

Use **`bruno-vs-code-extension`** (TypeScript, Jest), commits **`188dc118`..`cb503f07`** on the
first-parent history of `main`.

Why this repo:

- **StrykerJS already runs there.** `.code-metrics/scripts/mutation.mjs` produces a
  mutation-testing-elements report (last run: 3,408 mutants in 92 files of `shared/fileParsing`).
- **We know the refactorings.** We can check whether a mutant *should* have matched. With an
  unfamiliar repo, every mismatch would mean studying someone else's diff first.
- **The range has a useful mix of changes**: large refactorings, small fixes that shift lines, and
  dependency bumps that don't touch the source at all.

A popular OSS TypeScript library with a Stryker setup would add outside realism, but mismatches
would be harder to judge. Keep that as an optional second data set.

## Commit range

14 commits, inside the roadmap's 10–20. `R` = file renames detected by `git show -M`.

| Commit     | Date       | PR   | Change                                                     | R  | Expectation                               |
|------------|------------|------|------------------------------------------------------------|----|-------------------------------------------|
| `188dc118` | 2026-12-13 | #551 | Release 2.5.0                                              | 0  | Starting point                            |
| `1f7db609` | 2026-12-14 | #552 | Split `CollectionExplorer` into one module per command group | 1  | Moved functions across files (client)    |
| `9fb66352` | 2026-12-14 | #555 | Highlight failures in streamed CLI output                  | 0  | Small addition                            |
| `4e250f45` | 2026-12-14 | #556 | Split `CollectionItemProvider`, options object             | 0  | Moved functions (`shared/fileSystemCache`) |
| `112b6d28` | 2026-12-17 | #542 | Accept empty / trailing-comma `vars:secret` blocks         | 0  | Line shifts in `shared/fileParsing`       |
| `f1747742` | 2026-12-17 | #557 | Stop storing tree/test items in the client cache           | 0  | Refactoring (client)                      |
| `bcbffea4` | 2026-12-17 | #558 | Language server owns the collection model                  | 0  | Moved code (`shared/fileSystemCache`, server) |
| `d4e8162d` | 2026-12-18 | #560 | Dependabot bump                                            | 0  | **Control: 100% match**                   |
| `dbef8cda` | 2026-12-18 | #561 | Dependabot bump                                            | 0  | **Control: 100% match**                   |
| `78fbf75c` | 2026-12-18 | #562 | Dependabot bump                                            | 0  | **Control: 100% match**                   |
| `97794bc2` | 2026-12-18 | #563 | Fix explorer refresh                                       | 0  | Small fix                                 |
| `9ac0c14a` | 2026-12-18 | #564 | Route language features through one implementation per file type | 20 | Many file renames (`server/src`)    |
| `c1c58058` | 2026-12-18 | #565 | Make request routing in `server.ts` testable               | 0  | Functions extracted from `server.ts`      |
| `cb503f07` | 2026-12-20 | #567 | TS plugin uses the parsers from `shared`                   | 0  | Additions in `shared/fileParsing`         |

The three Dependabot commits don't touch the source. If they don't match 100%, the bug is in
mutrends, not in the fingerprints' robustness.

## Adjustment 1: widen the mutate scope

The existing script only mutates `shared/fileParsing`. In this range that folder mostly got new
features and fixes; the refactorings landed elsewhere:

| Folder                    | Refactoring commits |
|---------------------------|---------------------|
| `shared/fileSystemCache/` | #556, #558          |
| `server/src/`             | #564, #565          |
| `client/src/`             | #552, #557          |

Mutate at least **`shared/**` and `server/src/**`**. Add `client/src/**` only if its Jest tests
cover the explorer code properly.

**Decision:** `client/src/**` is included. The runs collect mutant sets without running tests
(adjustment 2), so test coverage doesn't matter for this measurement. Without the client, the
moved functions of #552 couldn't be checked.

The mutate scope must be the same at every commit. Otherwise mutants come and go for reasons
that have nothing to do with the fingerprints.

## Adjustment 2: collect mutant sets, not test results

A real run of `shared/fileParsing` alone took 66 minutes at concurrency 3. With the wider scope,
14 real runs would take a day or more.

Task 5 only needs the **set of mutants** per commit: the fingerprint doesn't depend on the status.
Option to get the reports fast:

- Stryker's `command` test runner with a no-op command (`commandRunner: { command: "true" }`)
  and `coverageAnalysis: "off"`. Every mutant then "survives", and the JSON report still lists
  all of them with source, location, mutator name and replacement.
- Measured (merge checklist of task 4): 3.5 minutes per commit at concurrency 10 for about
  17,700 mutants in 501 files of `shared/**` and `server/src/**`. Each commit is extracted
  with `git archive`, without `node_modules`. Stryker core 10.1.1 and `typescript` 6.0.3 (its
  tsconfig preprocessor needs it) are installed in a separate tools directory. The config:

  ```json
  {
    "testRunner": "command",
    "commandRunner": { "command": "true" },
    "coverageAnalysis": "off",
    "mutate": ["shared/**/*.ts", "server/src/**/*.ts", "!**/*.test.ts", "!**/*.spec.ts",
               "!**/*.d.ts", "!**/_testingUtils/**"],
    "ignorePatterns": ["/client", "/e2e", "/samples", "/syntaxes", "/tsPlugin", "/images",
                       "/issue-drafts", "/changelog.d", "/out", "/dist"],
    "concurrency": 10,
    "reporters": ["json"]
  }
  ```

- `cargo run --release --example match_reports -- BEFORE.json AFTER.json [DIFF]` (in
  `mutrends-ingest`) prints the measurement below for one pair. `DIFF` is the output of
  `git diff -U0 --no-renames`.

**Set up** in `tools/stability-test/` (see its README): `collect.sh` writes one report per commit,
`measure.sh` runs `match_reports` on every pair and on the first and last commit. The setup uses
StrykerJS 10.2.0 instead of 10.1.1, the version `locate.rs` was checked against.

Optionally add one or two real runs (e.g. at `188dc118` and `cb503f07`) to check that real reports
with `killedBy`/`coveredBy` are handled the same way.

Run every commit in a clean checkout or worktree, and keep the report's run directory at the repo
root so the file paths are comparable (see task 8 on relative paths).

## Measurement

For every consecutive pair of commits, run `match_mutants` and report:

1. **Strict matches** (same `id`)
2. **Fuzzy matches** (same `fuzzy_key`, paired in source order)
3. **Unmatched** on each side (removed / added)

Group the numbers in two ways:

- **Files at the same path vs. renamed or moved files.** The file path is part of both the ID and
  the fuzzy key (known limitation in the roadmap), so the 20 renames in #564 will lose all their
  mutants. That would pull the overall rate down even if the fingerprints are fine.
  - Same path: tells whether the fingerprints are good. **This number decides the checkpoint.**
  - Renamed/moved: tells how much the planned git rename detection is worth.
- **Inside vs. outside the git diff hunks.** A mutant whose code lies outside every changed hunk
  should always match. Every unmatched mutant outside a hunk is a fingerprint bug and worth a
  look. Unmatched mutants inside hunks are expected (code changed or removed).
  - One kind of miss is a known limitation, not a bug: new code next to a mutant has an
    identical mutant, and that one took the history (see "Known limitations" in
    `fingerprint.rs`). Then the unchanged mutant is unmatched outside the hunk, and its old
    partner is paired with a mutant inside the hunk. Count these separately. If they are
    common, `match_mutants` needs a diff of the code, not just four tokens on each side.

Also compare the first and last commit directly: it shows how much history survives the whole
range, not just one step.

## Checkpoint

- Dependabot commits: 100%.
- Same path, outside the diff hunks: close to 100%. Look at each miss.
- Moved functions in #552, #556, #558: if they mostly go unmatched, decide whether that's
  accepted (path change → known limitation) or a fingerprint problem (e.g. function name or
  index).

If these numbers are poor, fix the fingerprints before task 6 onwards build on them.
