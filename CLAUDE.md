# Working on mutrends

## Reviewing and fixing findings

- In a review, give for every finding: whether you recommend to fix it, document it or leave it,
  how complex the fix is, and how high the risk is that it breaks something else. I then decide on
  all findings at once.
- Fix all findings I approved in one session, one after the other. Make one commit per finding,
  with its tests and docs, so that a failure in CI is easy to trace. Findings with the same fix can
  share a commit. Commit without asking me first, but don't push unless I ask for it.
- Before each commit, run the tests that the fix affects. Run the whole test suite, clippy and the
  format check once, after the last fix.
- Only one session at a time changes a working tree. If the files change and it wasn't you, stop
  and tell me. A session that runs in parallel needs its own git worktree, with its own `target/`.

## Review findings (`crates/ingest`, `crates/store`)

- The module docs list guarantees and known limitations. Fix a finding only if it breaks a
  guarantee, or if the code is wrong in a way the docs don't allow for (a crash, lost data, a wrong
  error).
- Don't fix a finding that is already a known limitation, or that only shows a case where the line
  diff takes one of two identical lines for the other. Add a kind that is missing to the known
  limitations in the module docs, and stop there.
- A mutant on a changed line is a new mutant. That is intended, so a finding that it loses its
  history is not a bug.
- Don't add a matching rule for a single example. Each one so far broke other cases. A new rule
  needs a clear gain on real reports, not only in the simulation.
- Don't widen what the history covers (full and incremental runs on the main branch) as part of a
  fix. That is a decision for the roadmap.

## Property tests with 20,000 cases

- CI runs all of `fingerprint_properties` and `current_state_properties` with 20,000 cases on every
  pull request that changes the code they test (job `properties` in `.github/workflows/ci.yml`).
  Don't run all of them locally unless I ask for it: it takes about half an hour.
- Before finishing a change, run the normal tests, and 20,000 cases of only the properties that are
  new or changed:
  `PROPTEST_CASES=20000 cargo test --release -p mutrends-ingest --test fingerprint_properties -- --exact <property>`
- `current_state_properties` is a single test for all of its rules, so there is no way to run only
  the changed one. Run it locally with its normal number of cases, and leave the 20,000 to CI.
  Only if I ask for them:
  `PROPTEST_CASES=20000 cargo test --release -p mutrends-store --test current_state_properties`
- Say in the summary that the full run is still to come in CI. Don't claim that it passed.
- When the CI job fails, take the seed (the `cc` line) from its log or artifact, add it to the
  `.proptest-regressions` file of that test and reproduce the failure locally before fixing it.

## Fingerprints (`crates/ingest/src/fingerprint.rs`)

- The module docs list what is guaranteed, what is best effort and what is a known limitation.
  Code and docs must agree with that list; don't claim more anywhere else.
- When a review finds a bug, add a property to `crates/ingest/tests/fingerprint_properties.rs`
  for the rule it breaks, not just a test of its example. Check that the property fails
  without the fix.
- CI runs more cases, see "Property tests with 20,000 cases".

## Order of the runs (`crates/store/src/lineage.rs`, `current.rs`, `retire.rs`)

- `crates/store/tests/current_state_properties.rs` checks the rules of the current state on small
  random commit graphs, with merges, commits without a run and runs recorded in any order. The
  commits change and delete code, for the rules of retired mutants.
- When a review finds a bug, add a property there for the rule it breaks, or extend one, not just a
  test of its example. Check that it fails without the fix. If it only fails in rare cases, change
  what the test generates until they are common.
- A property may leave out a known limitation, but only that case, and its docs name it.
- Do the same for a new rule about which run comes first or counts, before the first review.
- CI runs more cases, see "Property tests with 20,000 cases".

## Matching (`crates/store/src/history.rs`, `crates/ingest/src/matching.rs`, `crates/ingest/src/lines.rs`)

- Same line, same history. Changed line, new mutant. That also holds for renamed files and for
  blocks of lines that move to another file. These are the guarantees to protect:
  `fingerprint_properties.rs` checks them, and CI runs its 20,000 cases for changes here too.
- Don't bring back pairing by the code around a mutant. It added 0.02% of matches on real reports,
  and every change to its rules broke other cases (see task 9 in `ROADMAP.md`).
- Before and after changing which mutants pair, run the simulation and compare the two results.
  The docs of `crates/store/examples/simulation.rs` have the commands.
- Look at the histories that got worse, not just the totals. Explain each kind, or document it
  as a known limitation in `crates/store/src/lib.rs` or `matching.rs`.
- The simulation doesn't replace a test of the example: rare cases may not come up in it.
