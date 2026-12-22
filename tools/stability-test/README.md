# ID stability test (phase 1, task 5)

Measures how many mutants `match_mutants` recognizes across 14 consecutive commits of a real
TypeScript repository. The commits and their pull requests are listed in `commits.txt`. The
results are below, and summarized under task 5 in `ROADMAP.md` at the repository root.

The fingerprints don't depend on a mutant's status, so the runs only collect the **set of
mutants** per commit: Stryker's `command` test runner runs `true`, and every mutant survives.
The report still has each file's source and each mutant's location, mutator and replacement.

## Requirements

- Node.js 22.12 or newer and access to the npm registry (on the first run only)
- A clone of the measured repository,
  [daniel-b92/bruno-vs-code-extension](https://github.com/daniel-b92/bruno-vs-code-extension),
  with the commits from `commits.txt`, by default at
  `~/git/bruno-vs-code-extension` (`REPO_DIR=...` to change). It is only read: each commit is
  extracted with `git archive` into a work directory.
- About 100 MB in `${TMPDIR:-/tmp}/mutrends-stability` (`WORK_DIR=...`) for Stryker and one
  extracted commit at a time, and about 100 MB for the reports in `results/` (6–7 MB each).

## Run

```sh
./collect.sh              # one report per commit, about 2.5 minutes each at concurrency 10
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

## Results

Run on 2026-12-22: StrykerJS 10.2.0, TypeScript 6.0.3, concurrency 10, about 2.5 minutes per
commit (4.5 for the first one). Every report is complete: 22,831 to 23,153 mutants in 604 to
638 files, all `Survived`.

**The checkpoint is met.** The Dependabot commits (#560–#562) don't touch the source, so
anything below 100% there would be a bug in mutrends: they match 100%. None of the misses
outside the diff hunks is a fingerprint bug.

| Pair    | PR    | Before | After  | Matched | Same path | Only old | Only new | Outside |
|---------|-------|-------:|-------:|--------:|----------:|---------:|---------:|--------:|
| 00..01  | #552  | 22,831 | 22,833 | 22,141  | 96.98%    | 0        | 665      | 0       |
| 01..02  | #555  | 22,833 | 22,843 | 22,830  | 99.99%    | 0        | 10       | 0       |
| 02..03  | #556  | 22,843 | 22,850 | 22,510  | 98.54%    | 0        | 297      | 0       |
| 03..04  | #542  | 22,850 | 22,828 | 22,764  | 99.62%    | 0        | 0        | 0       |
| 04..05  | #557  | 22,828 | 22,853 | 22,611  | 99.05%    | 0        | 39       | 6       |
| 05..06  | #558  | 22,853 | 23,108 | 22,595  | 99.39%    | 120      | 357      | 2       |
| 06..07  | #560  | 23,108 | 23,108 | 23,108  | 100.00%   | 0        | 0        | 0       |
| 07..08  | #561  | 23,108 | 23,108 | 23,108  | 100.00%   | 0        | 0        | 0       |
| 08..09  | #562  | 23,108 | 23,108 | 23,108  | 100.00%   | 0        | 0        | 0       |
| 09..10  | #563  | 23,108 | 23,105 | 23,072  | 99.84%    | 0        | 0        | 0       |
| 10..11  | #564  | 23,105 | 23,073 | 22,229  | 98.95%    | 640      | 782      | 0       |
| 11..12  | #565  | 23,073 | 23,080 | 22,898  | 99.24%    | 0        | 181      | 0       |
| 12..13  | #567  | 23,080 | 23,153 | 23,035  | 99.81%    | 0        | 54       | 0       |
| 00..13  | all   | 22,831 | 23,153 | 20,298  | 91.97%    | 760      | 2,396    | 8       |

- *Same path*: the share of the old report's mutants, in files that the new report still has,
  that matched.
- *Only old* / *only new*: mutants in files that only the old or only the new report has.
- *Outside*: unmatched mutants outside every diff hunk. Their code didn't change, so each one is
  either a fingerprint bug or a known limitation. Unmatched mutants inside the hunks are expected.

### Same path, outside the hunks

8 misses in 13 steps, in two places. The 8 misses of `00..13` are the same two places.

1. **`client/src/testRunner/testTreeUtils/addTestItemAndAncestorsToTestTree.ts:52`, #557, 6
   mutants** (3 removed, 3 added): the line `if (!testItem) {` is the same, so git keeps it
   outside the hunks. But #557 deleted the function it was in (`addMissingAncestorItemsToTestTree`)
   and wrote a new loop in `addTestItemAndAncestorsToTestTree`. The old check warns and stops,
   the new one creates a missing test item. These are different mutants, so leaving them
   unmatched is right. `match_mutants` has no step for code that moves into a function that
   both sides have, with the code around it changed. That doesn't matter here.
2. **`client/src/extension.ts:202–203`, #558, 2 mutants** (removed): `createNeededHandlers` had
   `workspace.workspaceFolders?.map((folder) => folder.uri.fsPath) ?? []` twice. #558 deleted
   the first copy (line 183, inside a hunk) and changed the arguments next to the second. The
   tokens around both old copies were as close to the new one, the earlier one won the tie,
   and the copy that stays took over the history of the deleted one. This is the counterpart,
   for deleted code, of the known limitation for inserted code. It is now in the known
   limitations of `fingerprint.rs`, and the test
   `a_deleted_identical_mutant_can_pass_its_history_on` covers it.

Both misses happen only with identical mutants of one function, or code rewritten in place. A
diff of the code would fix the second one, but 2 mutants in 13 steps don't justify that.

### Moved functions and renames

Moved functions mostly go unmatched, and every time because they moved to another file: the path
is part of every fingerprint (known limitation). None of the losses come from a function name or
an occurrence index.

- **#552**: 690 mutants removed inside hunks, 663 of them in
  `client/src/treeView/internal/collectionExplorer.ts` (−1,746 lines). 665 are in the 13 new
  files under `client/src/treeView/internal/explorer/`.
- **#556**: 333 removed, 295 of them in `shared/fileSystemCache/external/collectionItemProvider.ts`.
  297 are in 5 new files, such as `collectionFileChangeHandler.ts`.
- **#558**: 120 mutants in 2 deleted files (`fileSystemCacheSyncingHelper.ts`,
  `waitForFilesFromFolderToBeInSync.ts`), 357 in 5 new ones (`collectionModelMirror.ts`,
  `collectionModelPublisher.ts`, `baseCollectionModel.ts` and others).
- **#564**: 20 renames (11 source files, 9 tests), 640 mutants only before and 782 only after.
  Git rename detection would recover these, but not the functions of #552, #556 and #558: they
  moved into new files with other content, which git does not take for renames.

How much of that code moved and how much was rewritten: of the mutants lost from the shrunk
and deleted files, this many have a mutant with the same mutator, replacement and original text
in the new files of the same commit (a multiset comparison, so an upper bound for moved code):

| PR   | Lost | Same mutant in a new file |
|------|-----:|--------------------------:|
| #552 | 683  | 416 (61%)                 |
| #556 | 329  | 197 (60%)                 |
| #558 | 120  | 11 (9%)                   |

Over the whole range, 91.97% of the mutants at the same path keep their history, and 88.91% of
all mutants. Most of the losses come from code that moved into new files, not from renames. To
keep that history, matching has to follow mutants across files, not only through git's renames
(task 13 of the roadmap). In #552 and #556 that could be worth up to about 60% of the lost
mutants, in #558 little: the server's collection model is new code, not moved code.
