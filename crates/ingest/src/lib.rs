//! Turns an engine's report into mutants with a stable identity.
//!
//! Parses mutation-testing-elements JSON, captures run metadata, re-parses the
//! source with tree-sitter and computes fingerprints. Never runs tests.

pub mod fingerprint;
pub mod locate;
pub mod report;
