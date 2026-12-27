# ID stability test (phase 1, task 5)

Measures how many mutants `match_files` recognizes across 14 consecutive commits of a real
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
| `results/measure/<a>..<b>.txt` | Output of `match_reports`: the counts, the skipped files, then every unmatched mutant outside the diff hunks |
| `results/measure/<a>..<b>.diff` | `git diff --histogram -U1` of the mutate scope, which `match_reports` reads (all options are in `measure.sh`) |
| `results/measure/<a>..<b>.renames` | The renames that `git diff -M` detects, which `match_reports` reads |

`measure.sh` prints one line per pair. The **same-path** rate decides the checkpoint. Outside their
own path, mutants only match in a file that git takes for renamed (`renamed`) or, once task 13 of
the roadmap has that, in lines that moved to another file (`moved`, 0 until then). The mutants of
files that only one report has are counted in `only-old` and `only-new`, also those that match
through a rename. A file of an unsupported type, such as `App.vue`, is skipped: its mutants are
counted apart, and `skipped` is the number of such files.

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
638 files, all `Survived`. The matches were measured again on the same reports on 2026-12-24,
after `match_files` was reduced to a line diff (a mutant on a changed line is a new one), and on
2026-12-27, after it started to follow renames.

**The checkpoint is met.** The Dependabot commits (#560–#562) don't touch the source, so
anything below 100% there would be a bug in mutrends: they match 100%. No miss is outside the diff
hunks.

| Pair    | PR    | Before | After  | Matched | Renamed | Same path | Only old | Only new | Skipped | Outside |
|---------|-------|-------:|-------:|--------:|--------:|----------:|---------:|---------:|--------:|--------:|
| 00..01  | #552  | 22,831 | 22,833 | 22,141  | 0       | 96.98%    | 0        | 665      | 0       | 0       |
| 01..02  | #555  | 22,833 | 22,843 | 22,830  | 0       | 99.99%    | 0        | 10       | 0       | 0       |
| 02..03  | #556  | 22,843 | 22,850 | 22,504  | 0       | 98.52%    | 0        | 297      | 0       | 0       |
| 03..04  | #542  | 22,850 | 22,828 | 22,752  | 0       | 99.57%    | 0        | 0        | 0       | 0       |
| 04..05  | #557  | 22,828 | 22,853 | 22,598  | 0       | 98.99%    | 0        | 39       | 0       | 0       |
| 05..06  | #558  | 22,853 | 23,108 | 22,591  | 0       | 99.38%    | 120      | 357      | 0       | 0       |
| 06..07  | #560  | 23,108 | 23,108 | 23,108  | 0       | 100.00%   | 0        | 0        | 0       | 0       |
| 07..08  | #561  | 23,108 | 23,108 | 23,108  | 0       | 100.00%   | 0        | 0        | 0       | 0       |
| 08..09  | #562  | 23,108 | 23,108 | 23,108  | 0       | 100.00%   | 0        | 0        | 0       | 0       |
| 09..10  | #563  | 23,108 | 23,105 | 23,071  | 0       | 99.84%    | 0        | 0        | 0       | 0       |
| 10..11  | #564  | 23,105 | 23,073 | 22,856  | 640     | 98.89%    | 640      | 782      | 0       | 0       |
| 11..12  | #565  | 23,073 | 23,080 | 22,898  | 0       | 99.24%    | 0        | 181      | 0       | 0       |
| 12..13  | #567  | 23,080 | 23,153 | 23,021  | 0       | 99.74%    | 0        | 54       | 0       | 0       |
| 00..13  | all   | 22,831 | 23,153 | 20,899  | 640     | 91.79%    | 760      | 2,396    | 0       | 0       |

- *Renamed*: matches in a file that git takes for renamed.
- *Same path*: the share of the old report's mutants, in files that the new report still has and
  that aren't skipped, that matched at their path.
- *Only old* / *only new*: mutants in files that only the old or only the new report has, without
  skipped files.
- *Skipped*: files of an unsupported type.
- *Outside*: unmatched mutants that no diff hunk touches on any of their lines. Each one would need
  a look. Unmatched mutants that a hunk touches are expected.

### Same path, outside the hunks

None, in all 13 steps and in `00..13`. `measure.sh` has to use `git diff --histogram` for that, the
algorithm of `match_files`. With git's default one, there were 4 in #567, and the same 4 in `00..13`,
since it takes other lines for unchanged:

- **`shared/fileSystem/util/collectionRootFolderHelper.ts`, #567** (line 241 before, 199 after):
  the condition of an `if` was rewritten. Its block, from `) {` to `}`, has the same three lines in
  both, so git's default diff takes them for unchanged. `git diff --histogram` shows the whole old
  `if` as removed and the new one as added. Leaving the two unmatched is right.
- **`shared/fileParsing/external/shared/getCollectionRootFileSections.ts`, #567** (line 22 before, 15
  after): the block of a `catch`. #567 moved most of `getBrunoJsonSection` into a new function above
  it. Git's default diff takes the lines of the `catch` for unchanged. `git diff --histogram` shows
  the whole new function as added and the old body as removed.

Before `match_files` compared the lines, there were 8 others, which match now:

1. **`client/src/testRunner/testTreeUtils/addTestItemAndAncestorsToTestTree.ts:52`, #557**, 3
   mutants before and 3 after: the line `if (!testItem) {` is the same, but #557 deleted the
   function it was in (`addMissingAncestorItemsToTestTree`) and wrote a new loop in
   `addTestItemAndAncestorsToTestTree`. The old check warns and stops, the new one creates a missing
   test item. So these are different mutants, and the new ones now take over the history, as the
   line does in `git blame`. This is a known limitation of `matching.rs`.
2. **`client/src/extension.ts:202–203`, #558**, 2 mutants: `createNeededHandlers` had
   `workspace.workspaceFolders?.map((folder) => folder.uri.fsPath) ?? []` twice. #558 deleted the
   first copy and changed the arguments next to the second. The tokens around both old copies were
   as close to the new one, so the copy that stays took over the history of the deleted one. With
   the line diff, it keeps its own.

### Moved functions and renames

Moved functions go unmatched, nearly always because they moved to another file: apart from renames,
a mutant is only looked for at its own path. Moving within a file loses the history too, but is rare
here.
A renamed function only affects the mutants on the line with its name.

- **#552**: 690 mutants removed inside hunks, all of them in
  `client/src/treeView/internal/collectionExplorer.ts` (−1,746 lines). 665 are in the 13 new
  files under `client/src/treeView/internal/explorer/`.
- **#556**: 339 removed, 331 of them in `shared/fileSystemCache/external/collectionItemProvider.ts`.
  297 are in 5 new files, such as `collectionFileChangeHandler.ts`.
- **#558**: 120 mutants in 2 deleted files (`fileSystemCacheSyncingHelper.ts`,
  `waitForFilesFromFolderToBeInSync.ts`), 357 in 5 new ones (`collectionModelMirror.ts`,
  `collectionModelPublisher.ts`, `baseCollectionModel.ts` and others).
- **#564**: 20 renames (11 source files, 9 tests), 640 mutants only before and 782 only after.
  All 640 match through git's rename detection. That doesn't help the functions of #552, #556 and
  #558: they moved into new files with other content, which git does not take for renames.

How much of that code moved and how much was rewritten: of the mutants lost from the shrunk
and deleted files, this many have a mutant with the same mutator, replacement and original text
in the new files of the same commit (a multiset comparison, so an upper bound for moved code):

| PR   | Lost | Same mutant in a new file |
|------|-----:|--------------------------:|
| #552 | 690  | 416 (60%)                 |
| #556 | 331  | 197 (60%)                 |
| #558 | 120  | 11 (9%)                   |

Over the whole range, 91.79% of the mutants at the same path keep their history, and 91.54% of
all mutants (88.73% without renames). Most of the remaining losses come from code that moved into
new files. To keep that history, matching has to follow moved lines across files (task 13 of the
roadmap). In #552 and #556 that could be worth up to about 60% of the lost mutants, in #558
little: the server's collection model is new code, not moved code.
