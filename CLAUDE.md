# Working on mutrends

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

## Fingerprints (`crates/ingest/src/fingerprint.rs`)

- The module docs list what is guaranteed, what is best effort and what is a known limitation.
  Code and docs must agree with that list; don't claim more anywhere else.
- When a review finds a bug, add a property to `crates/ingest/tests/fingerprint_properties.rs`
  for the rule it breaks, not just a test of its example. Check that the property fails
  without the fix.
- Before finishing a change there, run more cases:
  `PROPTEST_CASES=20000 cargo test --release -p mutrends-ingest --test fingerprint_properties`

## Order of the runs (`crates/store/src/lineage.rs`, `current.rs`, `retire.rs`)

- `crates/store/tests/current_state_properties.rs` checks the rules of the current state on small
  random commit graphs, with merges, commits without a run and runs recorded in any order. The
  commits change and delete code, for the rules of retired mutants.
- When a review finds a bug, add a property there for the rule it breaks, or extend one, not just a
  test of its example. Check that it fails without the fix. If it only fails in rare cases, change
  what the test generates until they are common.
- A property may leave out a known limitation, but only that case, and its docs name it.
- Do the same for a new rule about which run comes first or counts, before the first review.
- Before finishing a change there, run more cases:
  `PROPTEST_CASES=20000 cargo test --release -p mutrends-store --test current_state_properties`

## Matching (`crates/store/src/history.rs`, `crates/ingest/src/matching.rs`, `crates/ingest/src/lines.rs`)

- Same line, same history. Changed line, new mutant. That also holds for renamed files and for
  blocks of lines that move to another file. These are the guarantees to protect:
  `fingerprint_properties.rs` checks them, so run the 20,000 cases above here too.
- Don't bring back pairing by the code around a mutant. It added 0.02% of matches on real reports,
  and every change to its rules broke other cases (see task 9 in `ROADMAP.md`).
- Before and after changing which mutants pair, run the simulation and compare the two results.
  The docs of `crates/store/examples/simulation.rs` have the commands.
- Look at the histories that got worse, not just the totals. Explain each kind, or document it
  as a known limitation in `crates/store/src/lib.rs` or `matching.rs`.
- The simulation doesn't replace a test of the example: rare cases may not come up in it.
