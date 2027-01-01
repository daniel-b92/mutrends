# Check of Stryker.NET as the C# engine (phase 2)

Is [Stryker.NET](https://github.com/stryker-mutator/stryker-net) good enough to be the second source
of mutrends? Checked on 2026-12-30 with version 5.2.0 and the .NET SDK 10.0.405, on Linux.

**Result: yes.** Its results are right and repeatable. mutrends needs a small mapping for its reports,
see [below](#what-mutrends-needs).

It was checked on one project, [GuardClauses](https://github.com/ardalis/GuardClauses) at `7a5cbc0`:
351 mutants and 833 test cases found by Stryker.NET, about 70 s per run with 2 workers, and at most
790 MB of memory. Two local changes were needed:

- Only build for `net10.0`, since the project also targets .NET 11.
- Fixed dates instead of `DateTime.Now` in the tests of the SQL date range, see
  [Limitations](#limitations-of-strykernet).

## Results

`verify_report.py` applies each mutant to the original source, rebuilds and runs the whole test suite,
without Stryker.NET:

| Reported | Mutants | Checked | Right |
|---|---|---|---|
| `Killed` | 193 | 192 | 192 |
| `Survived` | 32 | 30 | 30 |
| `NoCoverage` | 59 | 59 | 59 (no test fails) |
| `CompileError` | 1 | – | – |
| `Ignored` | 66 | – | – |

- The 4 mutants that weren't `Ignored` but couldn't be checked, incl. the `CompileError`, are in one
  condition that contains an `#if`, and don't compile when they are put into the source.
- All `Ignored` ones are "Removed by block already covered filter".
- Two runs of the same code gave the same mutants, IDs and statuses.

## Report

| Finding | Effect on mutrends |
|---|---|
| Schema version 2, with `projectRoot`, the source of each file, and `replacement`, `coveredBy` and `killedBy` | Has what fingerprints need |
| The paths of mutated files are absolute | `mutrends ingest` rejects the report. With paths relative to `projectRoot`, it archives it. |
| Locations start at 1. In the samples looked at, they match the source exactly. | Same as StrykerJS. The project has no non-ASCII code, so the unit of the columns is only known from the source code of Stryker.NET (UTF-16). |
| `killedBy` differs between two runs for 80 of the 193 killed mutants | A kill matrix from one run is incomplete |
| No `framework` and no `config` | The version of the engine isn't in the report, nor whether it was a diff run |
| No `duration` | No cost per kill |
| Files excluded with `--mutate` are included with their source, and their mutants are `Ignored` | Only so for files at the top of the project. Others have a placeholder as their source, which `ingest` leaves out, see `fixtures/stryker-net-sample` |

## `--since`

Checked on a branch that changes one line of one file:

- It tests all mutants of a changed file, not only those on changed lines, and all mutants covered by a
  changed test file. Uncommitted changes count.
- **All other mutants are in the report as `Ignored`**, with the `statusReason` "Removed by since
  filter": 330 of 352 on that branch. If nothing has changed, it still writes a report, with all of
  them `Ignored`.
- A tested mutant can have a `statusReason` that says why: "Mutant changed compared to target commit" or
  "One or more covering tests changed".
- **It compares with the target itself, not with the merge base:** `--since:main` also tested a file
  that only `main` had changed. `mutrends ingest --base` uses the merge base, so give Stryker.NET the
  merge base's commit ID (`git merge-base main HEAD`).
- The target is a branch, a tag or a full commit ID. `HEAD~1` is an error.

## `--with-baseline`

It reuses the results of an earlier report, and is marked as experimental. Not recommended for now:

- Without a stored baseline, it announces a complete test, but only tests what `--since` does, and
  the rest is `Ignored`.
- With a full report put in place as the baseline by hand, 298 of 352 mutants were still `Ignored`, and
  it logged that it couldn't find some mutants in the baseline's source.
- Reused results are marked, with the `statusReason` "Result based on previous run". "Result based on
  previous run was inconclusive" is a fresh one.

## Limitations of Stryker.NET

- If the name of a test case changes between two runs, as with `DateTime.Now` in the data of an xUnit
  theory, it stops with "Initial test run could not be completed".

## What mutrends needs

1. Make the absolute paths of mutated files relative, as `ingest` already does for test files.
2. Read `Ignored` with "Removed by since filter" as "not tested in this run", not as a status.
3. Tell fresh results from reused ones by the `statusReason`, not by the changed lines: with `--base`,
   the results on unchanged lines of a changed file would count as reused.
4. `tree-sitter-c-sharp`. Without a grammar, `rebuild` skips the files.

## Repeat it

With the .NET SDK, in a clone of the project with the two changes above:

```sh
dotnet tool install --global dotnet-stryker --version 5.2.0
(cd test/GuardClauses.UnitTests && dotnet-stryker --concurrency 2 --reporter json --output /tmp/stryker)
python verify_report.py /tmp/stryker/reports/mutation-report.json path/to/clone test/GuardClauses.UnitTests
```

`verify_report.py` takes about 5 s per mutant with 2 workers, so about 25 minutes. More workers need
more memory: by default, Stryker.NET uses several, depending on the number of cores.
