# ID stability test (phase 1, task 5)

Measures how many mutants `match_mutants` recognizes across 14 consecutive commits of a real
TypeScript repository. The plan, the choice of commits and what the numbers must show are in
`PLAN-phase1-task5.md` at the repository root.

The fingerprints don't depend on a mutant's status, so the runs only collect the **set of
mutants** per commit: Stryker's `command` test runner runs `true`, and every mutant survives.
The report still has each file's source and each mutant's location, mutator and replacement.

## Requirements

- Node.js 22.12 or newer and access to the npm registry (on the first run only)
- A clone of the measured repository with the commits from `commits.txt`, by default at
  `~/git/bruno-vs-code-extension` (`REPO_DIR=...` to change). It is only read: each commit is
  extracted with `git archive` into a work directory.
- About 100 MB in `${TMPDIR:-/tmp}/mutrends-stability` (`WORK_DIR=...`) for Stryker and one
  extracted commit at a time, and about 100 MB for the reports in `results/` (6–7 MB each).

## Run

```sh
./collect.sh              # one report per commit, about 4.5 minutes each at concurrency 10
./measure.sh              # matches consecutive reports, and the first with the last one
```

- `collect.sh` can be resumed: a commit whose report exists is skipped. Stop it at any time; only
  the interrupted commit starts over. `./collect.sh 188dc118 cb503f07` runs only these commits.
- Progress of a running commit: `tail -f results/logs/<nn>-<sha>.log`.
- `STRYKER_CONCURRENCY=6 ./collect.sh` for a machine with fewer cores.

## Output

| File | Content |
|------|---------|
| `results/reports/<nn>-<sha>.json` | The Stryker report of commit `nn` in `commits.txt` |
| `results/reports/<nn>-<sha>.meta.json` | Versions, run time, number of files and mutants, statuses |
| `results/measure/<a>..<b>.txt` | Output of `match_reports`: the counts, then every unmatched mutant outside the diff hunks |
| `results/measure/<a>..<b>.diff` | `git diff -U0 --no-renames` of the mutate scope, which `match_reports` reads |
| `results/measure/<a>..<b>.renames` | The renames that `git diff -M` detects, for the split by path |

`measure.sh` prints one line per pair. The **same-path** rate decides the checkpoint: the path is
part of every fingerprint, so mutants in a renamed or moved file can't match (known limitation).
They are counted in `only-old` and `only-new`, and the `.renames` file says how many of them
belong to a rename.

## Setup

- `stryker.config.json`: the mutate scope is `shared/**`, `server/src/**` and `client/src/**`
  without tests, test utilities and mocks. It is the same at every commit, so that no mutant comes
  or goes because the scope changed. `client/src` is included although its Jest tests don't cover
  the explorer code well: no tests run here, and the client holds the refactorings of #552
  and #557.
- `package.json`, `package-lock.json`: StrykerJS 10.2.0, the version that `locate.rs` was checked
  against, and TypeScript 6.0.3, which Stryker's tsconfig preprocessor needs. They are installed
  in the work directory, not in the measured repository.
- Stryker runs at the root of the extracted commit, so the report's paths are relative to the
  repository root, as fingerprints need. `check-report.mjs` rejects a report with other paths.
