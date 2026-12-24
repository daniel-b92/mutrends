# StrykerJS sample project and report fixtures

A small JS/TS project and the reports StrykerJS produced for it. The reports are unchanged
StrykerJS output and serve as test data for mutrends.

Versions: StrykerJS 10.2.0, Vitest runner, `coverageAnalysis: perTest`.

## Reports

State A is the committed sources. State B is state A plus [changes.patch](changes.patch).

| File | State | Run | Mutants | Reused |
|---|---|---|---|---|
| [reports/full.json](reports/full.json) | A | `--incremental`, no earlier results | 62 | none |
| [reports/incremental.json](reports/incremental.json) | B | `--incremental`, based on A | 62 | 53 |
| [reports/incremental-scoped.json](reports/incremental-scoped.json) | B | `--incremental --mutate src/pricing.js:10-16`, based on A | 62 | 11 in scope, 47 carried over |
| [reports/full-after.json](reports/full-after.json) | B | without `--incremental` | 62 | none |

`full-after.json` is the reference: what the results for state B really are.

`changes.patch` does four things:

- inserts a line at the top of `pricing.js`, which moves every mutant in the file
- rewrites the return expression of `applyDiscount`
- adds a test for `shippingCost`
- weakens a shared assertion helper in `pricing.test.js`, without changing any test body

The sources also contain cases for later tasks: non-ASCII text before a mutant on the same line
(`sizeLabel`) and identical mutants within one function (`countPositive`).

To recreate the reports, run `./regenerate.sh`. Durations and `projectRoot` differ on every run.

## How incremental reports mark reused results

**There is no official marker.** No field of the report schema says that a result was copied from
an earlier run. StrykerJS 10.2.0 does leave two side effects that tell them apart. There are two
kinds of reused results, and each needs its own check.

### 1. Reused in scope: `duration` is missing

The mutant was part of this run, and StrykerJS found no reason to test it again. It copies
`status`, `statusReason` and `testsCompleted` from the old result, but not `duration`.

A result with status `Killed`, `Survived` or `Timeout` and no `duration` was therefore reused.
In `incremental.json` the results without `duration` are exactly the 53 that StrykerJS logged as
reused (7 of them `NoCoverage`).

The check only works for reports of StrykerJS 10.1 or newer. The published packages before 10.1.1
(10.0.0 and 9.6.1 were checked) never write a `duration`, so there every result would look reused.

The check says nothing about other statuses: a freshly determined `NoCoverage` has no `duration`
either.

### 2. Carried over from outside the scope: `relativeFileName` is present

With `--mutate` limited to some files or lines, the report still contains the earlier results for
everything else. These entries **keep the old `duration`** and look freshly tested. They differ
from fresh results in three ways:

- they have an extra `relativeFileName` field, which is not part of the schema
- their `id` is not a number but a key such as `src/pricing.js@4:4-4:37\nAssignmentOperator: …`
- `coveredBy` and `killedBy` may be incomplete: references to tests that StrykerJS considers
  changed are dropped, and those tests can be missing from `testFiles`

In `incremental-scoped.json` the first two apply to all 47 mutants outside the range, and to none
inside. The third affects the five `shippingCost` mutants (`cart.ts:26-27`): both lists are empty,
although three of the mutants are `Killed`. The test they refer to, "large orders ship for free", is
missing from `testFiles`, although `changes.patch` only adds another test after it.

So check for `relativeFileName` first, then for `duration`.

### Reused results can be wrong

| Report | Mutant | Reported | Really |
|---|---|---|---|
| `incremental` | `pricing.js:21` `ConditionalExpression` → `true` | Killed | Survived |
| `incremental` | `pricing.js:25` `ConditionalExpression` → `true` | Killed | Survived |
| `incremental-scoped` | the two above | Killed | Survived |
| `incremental-scoped` | `cart.ts:27` `ConditionalExpression` → `true` | Survived | Killed |

The first two come from the weakened helper. StrykerJS detects changes to the tests themselves,
using their start positions, but not to code the tests call. It keeps reporting `Killed`. This is
exactly the test regression mutrends is meant to find, and an incremental run hides it.

The last one is outside the scoped run's range, so the new test was not considered.

## What this means for mutrends

- A reused result is not an observation. It must not count towards flakiness or regressions, and
  must not move "last tested at commit" forward.
- Test references on carried-over results are unreliable. An empty `killedBy` or `coveredBy` there
  does not mean that no test kills or covers the mutant.
- Regressions caused by changed helpers only show up once the mutant is really tested again, so a
  regular full run (or `--force`) is needed.
- Both markers are undocumented side effects and may change with any StrykerJS release. Recheck
  them with these fixtures when upgrading. For StrykerJS, only the markers tell reused results
  apart, not the run's recorded scope, see `crates/ingest/src/scope.rs`.
- The report records the run's options in `config.incremental`, `config.force` and
  `config.mutate`.
- The parser must accept unknown fields and arbitrary strings as mutant IDs.

The `duration` and `relativeFileName` behaviour follows from `mutants/incremental-differ.js` and
`mutants/mutant-test-planner.js` in `@stryker-mutator/core`. `Timeout` is covered by that code
only; none of the fixtures contains one.
