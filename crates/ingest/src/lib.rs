//! Turns an engine's report into mutants with a stable identity.
//!
//! Parses mutation-testing-elements JSON, captures run metadata (see [`git`]), records what the
//! run tested (see [`scope`]), archives the run (see [`ingest`]), re-parses the source with
//! tree-sitter, computes fingerprints and pairs the mutants of two commits (see [`matching`]).
//! Never runs tests.

mod engine;
pub mod fingerprint;
pub mod git;
pub mod ingest;
mod language;
mod lines;
pub mod locate;
pub mod matching;
pub mod report;
pub mod scope;
