# mutrends

**Mutation testing with memory.** History and analytics for mutation testing, for any engine.

> **Status:** early development (phase 2 of the [roadmap](ROADMAP.md)). It can collect reports
> and build a history database from them, but it has no commands to query that history yet.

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

## How to use it

Run your engine as usual, then add its report to the history:

```sh
npx stryker run
cargo run --release -p mutrends -- ingest reports/mutation/mutation.json --engine stryker
```

To run it in another repository, install the command with
`cargo install --path crates/cli` and call it as `mutrends ingest …` there. It needs the `json`
reporter of StrykerJS, and it stores each run in `.mutrends/archive/` at the top of the
repository, which git ignores.

Ingest a report before you commit again: it is recorded for the current commit, and it is
refused if its files or tests differ from those in the work tree, or if it was already ingested
for another commit. A run is marked as ephemeral, for your local view only, if tracked files have
uncommitted changes or if git doesn't track one of the report's files or tests. Other untracked
files don't count, even if the run used them. If `ingest` can't compare all tests with the work
tree (the report has no source for them, or they are compiled to a directory git ignores), it
warns you about them. `mutrends ingest --help` lists the options.

If the engine was limited to a diff, name the commit it started from:

```sh
mutrends ingest reports/mutation/mutation.json --engine stryker --base origin/main
```

mutrends then stores which lines of the report's files changed since your branch left that one,
including your uncommitted changes. These are nearly always the lines that
`git diff --histogram origin/main...HEAD` shows for the committed ones, but in code with many
repeated lines, the two can pick different ones. The run counts as `--mode diff` unless the report
says it was incremental. In CI, this needs enough of the history to reach that commit (with
`actions/checkout`: `fetch-depth: 0`). A partial clone (`git clone --filter`) also needs the old
versions of the changed files: run `git diff origin/main...HEAD` before `ingest`, which fetches
them.

If another engine than StrykerJS or Stryker.NET reused earlier results, pass `--mode incremental` as
well: unless its report has an `incremental` option, they count as results of this run otherwise.

On your main branch, `origin/main` is the commit you just pushed, so nothing differs from it. Name
the commit before the push instead, for example in GitHub Actions:

```sh
mutrends ingest reports/mutation/mutation.json --engine stryker --base ${{ github.event.before }}
```

There, pass `--mode diff` as well if StrykerJS runs with `--incremental` but may have
no incremental file from an earlier run. Its report then only has the mutants of the diff, and
without `--mode diff`, the others in those files would lose their history.

In CI, a pull request from a fork is recorded as `owner/repo:branch`. If your workflow checks out
the fork's branch by name, pass that as `--branch`: the branch may have got a newer commit since
the workflow was started, and the run would then be recorded for your own branch of that name.

Don't commit files the engine writes, such as its report or the incremental file of StrykerJS:
each run that changes one is marked as ephemeral.

Each work tree has its own archive. If you use `git worktree`, copy the files in
`.mutrends/archive/` to the archive of another work tree before you remove one: `git worktree
remove` deletes them without a warning.

### Stryker.NET

Stryker.NET writes each report to a new directory unless you give one:

```sh
(cd test/MyApp.Tests && dotnet stryker --reporter json --output ../../StrykerOutput/latest)
mutrends ingest StrykerOutput/latest/reports/mutation-report.json --engine stryker.net
```

With `--since`, give it the commit ID of the merge base, such as
`--since:$(git merge-base origin/main HEAD)`: it compares with the target itself, while `--base`
takes the commit where your branch left it. Its report still has all mutants, and those it didn't
test are stored as `Pending`, so they keep their earlier status. So on your main branch, ingest it
with `--mode incremental`: the run is then part of the history. If you limit a run with `--mutate`
instead, ingest it with `--mode diff`, or what it left out counts as ignored.

A report made on another machine, such as a CI artifact, may need `--run-dir`: give it the directory
of the mutated project, or of the solution if there are several projects. That is where its
`projectRoot` is in your repository, not the directory Stryker.NET ran in.

### The database

Then build the database from all runs so far:

```sh
mutrends rebuild
```

It creates `.mutrends/history.db`, an SQLite database with the runs, commits, mutants and one
result per mutant and run. A result that an incremental run of StrykerJS took over from an earlier
one is marked as `reused`: it says nothing about that run, and it can be out of date. Before
StrykerJS 10.1, this only works for results from outside the diff. So is a result that Stryker.NET
took from a baseline. The database is only a cache: run
`rebuild` again after new runs, and delete it whenever you like.

The table `current_state` says what holds now for each mutant of your main branch: its last known
status, and the run that status is from (`tested_run_id`). That is `NULL` if none of the runs that
count for the main branch tested the mutant: a reused result is no test, and runs of pull requests
don't count. It is also set for mutants without a test result: those that a run reported as
`NoCoverage` or `CompileError`, or a full or incremental one as `Ignored`. Runs with `--mode diff` of
clean commits on the main branch update the table too, but only for mutants that a full or
incremental run already has.

A mutant leaves the table when git shows that its file was deleted, or that one of its lines changed
or new ones were added between them. It is still in the history. The new mutant of a changed line
shows up in the table with the next full or incremental run. A mutant of a renamed file stays and is
listed at the old path until a full or incremental run reports it at the new one. One whose code
moved to another file is missing from the table between a `--mode diff` run and the next full or
incremental one. If git can't tell whether a line changed, for example in a shallow clone or for
files in Git LFS, the mutant stays, and `rebuild` warns you. In a partial clone, git may not be able
to tell that a file was renamed. Its mutants then leave the table like those of a deleted one, and
`rebuild` warns you too.

The history is made of the full and incremental runs on your main branch. If that isn't called
`main`, name it: `mutrends rebuild --main-branch master`. All other runs, such as those of pull
requests, of `--mode diff` or with uncommitted changes, are compared with the main branch and
never change its history. The one exception is a pull request from the main branch into another
one: CI runs of it count as runs on the main branch, unless you pass another name as `--branch`. A
mutant that a pull request adds starts its history when the main branch has it.

[`crates/store/src/lib.rs`](crates/store/src/lib.rs) describes the rules and their limits, and
[`crates/ingest/src/scope.rs`](crates/ingest/src/scope.rs) how reused results are told apart.

Planned, not implemented yet:

```sh
# See which mutants have survived the longest
mutrends show survivors --age
```

## How well mutants are recognized

Engines don't keep their mutant IDs stable from run to run, so mutrends computes its own. They
are based on the file path, the enclosing function, the mutated code and the kind of mutation.
Each run is compared with an earlier one on the main branch, normally that of the nearest earlier
commit. Between the two, a mutant normally keeps its history when its lines don't change, even if
lines are added, removed or changed around it. The unchanged lines are nearly always those that
`git diff --histogram` shows, but in code with many repeated lines, the two can pick different ones.
Plain `git diff` uses another algorithm and can differ more often. In rare cases, such as identical
lines next to each other, the diff can take one line for another. A merge is compared with its first
parent, so mutants that only came in through the other one can show up as new.

A file that git takes for renamed between the two commits keeps the history of its unchanged lines.
That is what `git diff -M` shows with git's default settings and without git attributes, whatever
yours say.

So does a block of lines that moves to another file, also with another indentation. It has to be
clear which block that is: at least 3 lines with 20 letters and digits, of which 3 that follow each
other are only once among everything that was removed, and only once among everything that was
added.

It loses its history and shows up as a new mutant when:

- one of its lines changes, even if only the formatting or the indentation does,
- its code moves to another place in the file,
- its code moves to another file in a block that is too small or not clear enough, or out of a file
  that the report leaves out, such as one that has no mutants left,
- its file is renamed and changed so much that git no longer takes it for the same one, and it is
  in no such block,
- its file is renamed, or its code moved, and git can't tell, for example because the repository
  doesn't have one of the two commits,
- in rare cases, new code before it changes how its line is parsed, for example after a syntax error.

mutrends doesn't guess whether a mutant on a changed line is still the same one: a lost history is
better than one that belongs to another mutant. If a commit is reverted and a file has exactly the
source of an earlier run again, its mutants get their old history back in the next full or
incremental run. There are rare exceptions: if some of them are identical, one of these can still
count as new, one that had already lost its history when its code moved can keep the newer one, and
one whose code moved to another file and was then deleted there can count as new.

Rarely, a mutant's history goes to the wrong mutant: when some lines read the same and one of them is
deleted, moved or a new copy, when a function is deleted and a new one next to it has some of the
same lines, or when code is deleted in one file and the same code is written anew in another one.

**Measured** on 14 consecutive commits of one TypeScript project, with about 23,000 mutants
each and several large refactorings: 98.8–100% of the mutants kept their history from one commit
to the next, and 95% from the first commit to the last. That includes 640 mutants of renamed files
and, from commit to commit, 888 whose code moved to another file. The test used a single project,
so the numbers are a first estimate, not a promise.

The docs of [`crates/ingest/src/matching.rs`](crates/ingest/src/matching.rs) and
[`crates/ingest/src/fingerprint.rs`](crates/ingest/src/fingerprint.rs) list what is guaranteed,
what is best effort and what is a known limitation.

## Supported engines

mutrends reads the
[mutation-testing-elements](https://github.com/stryker-mutator/mutation-testing-elements)
JSON format, which several engines can write.

| Language | Engine | Status |
|---|---|---|
| JavaScript / TypeScript | [StrykerJS](https://stryker-mutator.io/) | Reports can be ingested (phase 1) |
| C# | [Stryker.NET](https://github.com/stryker-mutator/stryker-net) | Reports can be ingested (phase 2) |

## Development

You need a stable [Rust toolchain](https://rustup.rs/) and a C compiler, which builds SQLite and
the tree-sitter grammars.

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
