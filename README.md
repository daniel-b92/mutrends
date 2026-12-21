# mutrends

**Mutation testing with memory.** History and analytics for mutation testing, for any engine.

> **Status:** early development (phase 1 of the [roadmap](ROADMAP.md)). Not usable yet.

## Why

Mutation testing engines generate mutants, run your tests against them and report which ones
survived. Each report is a snapshot: it doesn't tell you how an individual mutant developed
across commits.

mutrends doesn't replace your engine. It reads the engine's reports, recognizes the same mutant
from run to run, and keeps the history. That makes it possible to answer questions like:

- **Test regressions:** which mutants used to be killed and now survive, although the code didn't change?
- **Survivor age:** which survivors are new in this pull request, and which are old test debt?
- **Flaky mutants:** which mutants change their result without a code change?
- **Hotspots:** where does frequently changed code meet weak tests?

## How it will work

```sh
# Run your engine as usual
npx stryker run

# Add its report to the history
mutrends ingest reports/mutation/mutation.json --engine stryker --base main

# See which mutants have survived the longest
mutrends show survivors --age
```

These commands are planned, not implemented yet.

## Supported engines

mutrends reads the
[mutation-testing-elements](https://github.com/stryker-mutator/mutation-testing-elements)
JSON format, which several engines can write.

| Language | Engine | Status |
|---|---|---|
| JavaScript / TypeScript | [StrykerJS](https://stryker-mutator.io/) | Planned (phase 1) |
| Python | [irradiate](https://github.com/nwyin/irradiate) | Planned (phase 2) |

## Development

You need a stable [Rust toolchain](https://rustup.rs/).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

| Crate | Purpose |
|---|---|
| `crates/ingest` | Report parsing, run metadata, fingerprinting |
| `crates/archive` | Append-only storage of raw reports (the source of truth) |
| `crates/store` | SQLite cache, rebuilt from the archive |
| `crates/cli` | The `mutrends` command |

See [ROADMAP.md](ROADMAP.md) for the architecture, key decisions and phases.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT),
at your option.
