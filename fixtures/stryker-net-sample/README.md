# Stryker.NET sample project and report fixtures

A small C# project and the reports Stryker.NET produced for it. They are test data for mutrends, and
show what `crates/ingest/src/engine/stryker_net.rs` relies on.

Versions: Stryker.NET 5.2.0, .NET SDK 10.0.405, xUnit, on Linux.

## Reports

The first state is the committed sources. The second one changes a line of `Limits.cs`, the third
one also a line of `Pricing/Discount.cs`.

| File | State | Run |
|---|---|---|
| [reports/full.json](reports/full.json) | first | all mutants |
| [reports/since.json](reports/since.json) | second | `--since:<first> --mutate '!**/Labels.cs'` |
| [reports/baseline.json](reports/baseline.json) | third | `--with-baseline:<second>`, with `full.json` as the baseline |

They are unchanged Stryker.NET output, except that the directory they were made in is replaced by
`/work/sample`.

## What they show

- `projectRoot` is the directory of the mutated project, `src/App`, although Stryker.NET ran in
  `test/App.Tests`. The paths of the files are absolute.
- The reports have no `framework` and no `config`.
- `since.json` has `Text/Labels.cs`, which `--mutate` excludes, with the language `none`, no mutants
  and the text "File ignored by mutate filter" as its source. A file at the top of the project, such
  as `Limits.cs`, keeps its source and its mutants if it is excluded, as the check of Stryker.NET
  saw (see `tools/dotnet-engine-check`).
- Mutants that `--since` didn't test are `Ignored` with "Removed by since filter".
- Reused results are marked with "Result based on previous run". Those with "Result based on previous
  run was inconclusive" were tested again.

## Make them again

Run `./regenerate.sh`, with `dotnet-stryker` on the `PATH`. Durations differ from run to run.
