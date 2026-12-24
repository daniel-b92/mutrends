# Working on mutrends

## Review findings (`crates/ingest`, `crates/store`)

- The module docs list guarantees and known limitations. Fix a finding only if it breaks a
  guarantee, or if the code is wrong in a way the docs don't allow for (a crash, lost data, a wrong
  error).
- Don't fix a finding that is already a known limitation, or that only shows a case where
  best-effort matching picks the wrong mutant. Add a kind that is missing to the known limitations
  in the module docs, and stop there.
- Don't add a matching rule for a single example. Each one so far broke other cases. A new rule
  needs a clear gain in the simulation or on real reports.
- Don't widen what the history covers (full runs on the main branch) as part of a fix. That is a
  decision for the roadmap.

## Fingerprints (`crates/ingest/src/fingerprint.rs`)

- The module docs list what is guaranteed, what is best effort and what is a known limitation.
  Code and docs must agree with that list; don't claim more anywhere else.
- When a review finds a bug, add a property to `crates/ingest/tests/fingerprint_properties.rs`
  for the rule it breaks, not just a test of its example. Check that the property fails
  without the fix.
- Before finishing a change there, run more cases:
  `PROPTEST_CASES=20000 cargo test --release -p mutrends-ingest --test fingerprint_properties`

## Matching (`crates/store/src/history.rs`, `crates/ingest/src/matching.rs`, `crates/ingest/src/lines.rs`)

- A mutant on an unchanged line keeps its history. This is the guarantee to protect:
  `fingerprint_properties.rs` checks it, so run the 20,000 cases above here too.

- Before and after changing which mutants pair, run the simulation and compare the two results.
  The docs of `crates/store/examples/simulation.rs` have the commands.
- Look at the histories that got worse, not just the totals. Explain each kind, or document it
  as a known limitation in `crates/store/src/lib.rs` or `matching.rs`.
- The simulation doesn't replace a test of the example: rare cases may not come up in it.
