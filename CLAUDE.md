# Working on mutrends

## Fingerprints (`crates/ingest/src/fingerprint.rs`)

- The module docs list what is guaranteed, what is best effort and what is a known limitation.
  Code and docs must agree with that list; don't claim more anywhere else.
- When a review finds a bug, add a property to `crates/ingest/tests/fingerprint_properties.rs`
  for the rule it breaks, not just a test of its example. Check that the property fails
  without the fix.
- Fix only findings that break a guarantee. Record the others as known limitations in the
  module docs, or as something for the stability test (phase 1, task 5) to measure.
- Before finishing a change there, run more cases:
  `PROPTEST_CASES=20000 cargo test --release -p mutrends-ingest --test fingerprint_properties`
