# Mutation History in Rust – Roadmap

A tool-agnostic **history and analytics layer for mutation testing**, built as a Rust learning project.
Existing engines (StrykerJS, Stryker.NET, …) generate and run the mutants. This project ingests their
reports, gives every mutant a stable identity across runs, stores the history in SQLite, and turns it
into insights that no existing tool provides: test regressions, flaky mutants, survivor age,
kill matrices and risk hotspots.

**Pitch:** *Mutation testing with memory.*

**Guiding principle:** Four phases, strictly one after another. Each phase must be
usable on its own before the next one starts. Only exception: the release binaries (phase 3) can
come as soon as others want to try the tool.

---

## Why this project (the gap)

- Existing tools already cover the engine side well: diff-based runs, incremental runs,
  tree-sitter-based multi-language mutation, editor plugins.
- What they don't do: treat mutants as things **with a history**. A run is a snapshot;
  nothing tracks how individual mutants evolve across commits.
- Because many tools write the same report format (mutation-testing-elements), a history layer
  can work for **any language and any engine** that supports it.

---

## Architecture

```
Mutation engines (existing tools)
  StrykerJS (JS/TS) · Stryker.NET (C#) · Stryker4s · PIT · …
        │  write mutation-testing-elements JSON
        ▼
Ingest (Rust)  ◄── via `mutrends run -- <engine cmd>` or `mutrends ingest <report>`
  capture run metadata → archive raw report → re-parse source with tree-sitter
  → compute stable fingerprint
        │
        ▼
Report archive (source of truth, append-only)
  local dir · `mutation-history` git branch · CI artifact
        │  `mutrends rebuild`
        ▼
SQLite (derived cache) ◄──── git (gix): commits, changed files, churn
        │
        ▼
Analytics (Rust library)
  lifecycle · regressions · flakiness · kill matrix · hotspots
        │
        ▼
Surfaces: CLI (--json) · PR comments · editor (later)
```

- **Ingest** knows report formats, never runs tests.
- **Fingerprinting** is done by this project, never taken from the engine.
- **Analytics** is a library crate with no CLI or output-formatting logic.
- **CLI** is a thin layer (arguments, output). Surfaces talk to the CLI only (`--json`).

Suggested workspace layout:

```
crates/
  ingest/        # report parsing (serde), run metadata, source re-parsing, fingerprinting
  archive/       # append-only raw report storage (local dir, git branch)
  store/         # SQLite cache schema + queries (rusqlite), rebuild from archive
  analytics/     # statistics, trends, comparisons
  cli/           # binary
  revert-runner/ # (phase 4) small own engine for revert mutants
```

---

## Key decisions (settle in phase 1 – expensive to change later)

### 1. Own stable mutant IDs – never trust the engine's IDs
Engine IDs are not stable: Stryker reassigns its IDs between runs, and Python tools use
positional names (e.g. `module.x_func__irradiate_1`) that shift when a mutant is added above.

The report contains each file's full source plus every mutant's location, mutator name and
replacement. So the fingerprint is computed here:

ID = hash of
- file path
- enclosing function/method (name, found via tree-sitter)
- node type (tree-sitter)
- mutation kind (mutator name + replacement)
- original text of the node

Plus a **fuzzy key** (all fields except the file path, the enclosing function name and the
occurrence index, and without the indentation of the lines after the first), so that renaming a
function or a file doesn't break the history of every mutant inside it. From commit to commit, a
mutant keeps its history if its lines didn't change and the key is the same, at the same path or in a
file that git takes for renamed, or in a block of lines that moved to another file.

### 2. Input format: mutation-testing-elements JSON
The Stryker report schema. Supported natively by StrykerJS, Stryker.NET, Stryker4s,
irradiate and others; adapters exist for further tools (e.g. cosmic-ray).
Optional fields (`coveredBy`, `killedBy`) vary by tool – every statistic must degrade
gracefully when they are missing.

### 3. Partial runs: a "current state" model
In diff mode a report only covers changed code. A mutant missing from a report means
**"not tested this run"**, not "deleted". Rules:
- A mutant is only retired when git shows its code is actually gone or changed.
- Every mutant has a *last known status* plus *last tested at commit*.
- Status counts and scores are always computed from the merged current state,
  never from a single partial report.

### 4. Raw reports are the source of truth – SQLite is only a cache
Every ingested report is stored unchanged (gzipped) together with its run metadata, append-only.
The SQLite database is derived from that archive and can be rebuilt at any time (`mutrends rebuild`).
- Merging local and CI history = pull the archive, rebuild.
- Schema changes need no migrations – just rebuild.
- Bugs in the fingerprint logic can be fixed retroactively by recomputing IDs from the original data.

---

## Ingestion & storage

### How data gets in
Users only ever hand over the engine's report file; everything else is collected by this tool.

**Wrapper mode** (best experience) – the tool runs the engine itself:
```
mutrends run -- npx stryker run --incremental
```
- Records git context before the run, finds the report afterwards via an **engine preset**
  (e.g. `stryker → reports/mutation/mutation.json`), then ingests it.
- Sees the engine arguments, so it knows the run's **scope** (which files/lines were mutated).

**Explicit ingest** (most flexible) – engine runs as usual, then:
```
npx stryker run
mutrends ingest reports/mutation/mutation.json --engine stryker --base main
```
- For CI pipelines and engines without a preset.
- `--base <ref>` defines the diff the run covered (the report alone doesn't reliably say what was in scope).

**CI step** – explicit ingest packaged as a GitHub Action / script:
engine run → `mutrends ingest` → push to archive → optional PR comment.
The most important channel: clean commits, regular runs, real history.

### What is stored per run
- The raw report (unchanged, gzipped)
- Commit SHA, parent(s), branch, dirty-working-tree flag
- Engine name + version, mode (full / diff / incremental)
- Scope: files and line ranges actually mutated
- Origin (CI vs. local), start time, duration

**Trap – reused results:** in incremental mode an engine may copy earlier results into the new
report. These must not count as fresh observations, or flakiness and regression detection get
polluted. Check whether the engine marks reused results; if not, rely on the recorded scope to
decide which results were actually re-tested in this run.

**StrykerJS 10.2.0:** there is no official marker, only side effects, and reused results can be
stale. See [the fixture notes](fixtures/stryker-sample/README.md).

### Where the history lives
| Backend | Use case | Notes |
|---------|----------|-------|
| Local dir (`.mutrends/archive/`) | Single developer, phase 1 | Simplest; gitignored |
| `mutation-history` git branch | Shared history across team + CI | Like `gh-pages`; one file per run, append-only |
| git notes (`refs/notes/mutation`) | Optional alternative | Attached directly to commits; less familiar to users |
| CI artifact / cache | CI-only setups | Needs a restore step before each run |

**Local runs on a dirty working tree** are stored as **ephemeral**: visible in the local view
("did my new test kill it?"), never pushed to the shared history, since they belong to no commit.

### A typical week, end to end
1. CI runs `mutrends run -- npx stryker run` on every push to `main` and appends the report
   to the `mutation-history` branch.
2. On each PR, CI runs in diff mode against `main`, ingests the result and comments:
   "2 new survivors, 1 test regression in `pricing.ts`".
3. A developer runs `mutrends sync` (pull the branch, rebuild SQLite), then
   `mutrends show survivors --age` to see the oldest survivors in their module.

---

## Phase 1 – Ingest + fingerprint (StrykerJS)

**Tasks** – each one is a separate PR. Fingerprinting and the stability test come before any
storage work, because stable IDs are the riskiest assumption and testing them needs neither the
archive nor SQLite.

**A: Prove the IDs are stable**
- [x] **1. Fixtures and incremental check:** small JS/TS sample project with real full and
      incremental StrykerJS reports; document how incremental reports mark reused results
      (see "Trap – reused results")
- [x] **2. Report parsing:** parse mutation-testing-elements JSON with `serde` (handle schema
      versions and missing optional fields) – *needs 1*
- [x] **3. Locate mutants:** re-parse each file's `source` with tree-sitter (JS/TS), map the
      location to the mutated node and its enclosing function – *needs 2*
  - StrykerJS 10.2.0 counts columns in UTF-16 code units (a BOM is one) and ends lines at
    every JavaScript line terminator, incl. `U+2028`/`U+2029` inside strings; tree-sitter counts
    bytes. See `crates/ingest/src/locate.rs`.
- [x] **4. Fingerprints:** compute stable IDs, incl. a fuzzy key – *needs 3*
  - Identical mutants in the same function must not share an ID
    (e.g. add an occurrence index within the function).
  - Decide first: naming functions passed to a call. `const B = memo(() => …)` has no function
    name today, and `m = debounce(() => …)` in class `A` is just `A`, so in React code whole
    components would rely on the occurrence index alone.
    - Recommended: name an anonymous function after the variable or field its call is assigned
      to (`B`, `A.m`), if it is a direct argument of that call, also through nested calls such as
      `memo(forwardRef(() => …))`. A function's own name still wins.
    - Do this only outside named functions. Inside one, the enclosing function already tells
      mutants apart, and for `const xs = items.filter((x) => …)` the ID would otherwise depend on
      the name of a local variable.
    - Implement it in `assigned_name` in `crates/ingest/src/locate.rs`, before any IDs are
      stored: changing it later changes the IDs.
  - Done in `crates/ingest/src/fingerprint.rs`: SHA-256 over length-prefixed fields, with a
    version in every hash (`VERSION`). `Fingerprint` has a strict `id` and a `fuzzy_key` (without
    path, function or index). The grammars are pinned with `=`, because they decide the IDs. The call
    naming is in `call_assigned_name` of each language in `crates/ingest/src/language/`.
  - The module docs of `fingerprint.rs` list what is guaranteed, what is best effort and what
    is a known limitation. `crates/ingest/tests/fingerprint_properties.rs` checks the
    guarantees with property tests. CI runs them with 20,000 cases, see `CLAUDE.md`.
  - History must follow the matching, not the `id`: an identical place inserted above shifts
    the occurrence index, so a new mutant can get an old one's `id`.
  - Limits, accepted for now:
    - After an identical place is inserted above a mutant, the new mutant gets the old one's
      `id`. The history follows the matches (task 9).
    - Mutants without text are numbered among the report's mutants without text, so partial
      reports can change their IDs. In reports of the same source, they are matched by offset
      instead.
    - Renaming a file changes the IDs of its mutants. Their history follows git's renames (task
      13).
- [x] **5. ID stability test:** run StrykerJS at 10–20 consecutive commits of a real repo
      and measure how many mutants are matched across commits
      (line insertions, renames, moved functions) – *needs 4*
  - Measured on 14 consecutive commits of `bruno-vs-code-extension` (TypeScript, about 23,000
    mutants per commit) with the setup in `tools/stability-test/`. Stryker ran a no-op test
    command, since the fingerprints don't depend on a mutant's status.
  - The checkpoint is met. The three Dependabot commits match 100%. In files that keep their
    path, 97–100% of the mutants match from one commit to the next, and 92% from the first
    commit to the last. Every mutant outside the diff hunks matches. (Measured again with the
    matching of task 9.)
  - Most of the lost history is code that moved into new files (#552, #556, #558), then file
    renames (#564). Over the whole range, 88.7% of all mutants keep their history. Task 13
    follows mutants across files.
  - The numbers come from one repo, whose refactorings we know. Still open and optional: a
    second data set (a popular OSS TypeScript library) and a real run with `killedBy` and
    `coveredBy`.

**Checkpoint:** if the match rate is poor, fix the fingerprints before building on them.

**B: Store runs**
- [x] **6. Git context:** capture commit, parent(s), branch and dirty flag via `gix`
  - `GitContext::capture(dir)` in `crates/ingest/src/git.rs`. It also returns the work tree's
    root, which task 8 needs to make report paths relative to the repo root. The module docs
    list what is recorded and the limits.
  - `dirty` means tracked files differ from `HEAD`, staged or not. Untracked files don't
    count: a run's own output (`.mutrends/`, `.stryker-tmp/`) would make every second run
    ephemeral. Task 8 can check the report's file paths against the index instead.
  - `branch` is `None` on a detached `HEAD`, which is how CI checks out a pull request: task 8
    needs a way to pass the branch in (`--branch` or the CI environment).
  - A bare repository or one without a commit is an error.
- [x] **7. Local archive backend** (`.mutrends/archive/`): run metadata format, gzipped raw
      reports, append-only
  - `Archive` in `crates/archive/src/lib.rs`: one gzipped file per run, a line of JSON metadata
    (`RunMetadata`) followed by the report unchanged. The module docs list the layout, what is
    guaranteed, how the format may change and the limits.
  - The crate doesn't depend on `mutrends-ingest`: task 8 fills `RunMetadata` from the
    `GitContext`, with `run_dir` relative to its `root`, and opens the archive with
    `Archive::in_work_tree`.
  - The same report recorded at two different times is two runs. Task 8 has to decide whether
    ingesting a report twice should be refused.
- [x] **8. `mutrends ingest <report> --engine <name>`:** explicit ingest incl. engine, mode, origin
      and duration; mark dirty-tree runs as ephemeral; print a short summary – *needs 2, 6, 7*
  - Fingerprints need paths relative to the repo root, but a report's keys are relative to the
    directory the engine ran in. Convert them here, and store that run directory in the
    archive: if it is not recorded at ingest, it may not be recoverable later.
  - `ingest` in `crates/ingest/src/ingest.rs`, called by the CLI. The module docs list how the
    run directory is found, what is checked and the limits.
  - A report whose files or tests differ from the work tree is refused, since an archived run
    can't be removed: it was made from other code, or the run directory is wrong. So is a report
    without files. A run with a mutated or test file git doesn't track is ephemeral.
    A report whose `projectRoot` is in another work tree is refused, unless `--run-dir` is given.
  - The same report is stored once per commit, engine and run directory, and refused for another
    commit, where it is most likely left over; `--again` stores it anyway. An ephemeral run only
    blocks another ephemeral one of the same commit. A clean run of that commit is stored with a
    warning, since the changes were undone, not committed.
  - A pull request from a fork is recorded as `owner/repo:branch`, so that it doesn't pass
    for a branch of this repository, even if the workflow checked it out by name. The branch CI
    names is only recorded for the commit CI started for, so a workflow that may check out a newer
    commit by name has to pass `--branch`.
  - Each work tree has its own archive, so removing a linked one deletes its runs.
  - Without `--base` (task 10), the scope is stored as unknown, and `--mode` defaults to
    `incremental` if the report says so, else `full`. A run limited to a diff then needs
    `--mode diff`.
  - The git state is read at ingest, not when the engine ran. Wrapper mode (phase 2) closes
    this gap.
- [x] **9. SQLite schema and `mutrends rebuild`:** runs, commits, mutants (by fingerprint) and
      results per run, recreated entirely from the archive; print a short summary – *needs 4, 8*
  - Key a mutant's history by its own identity, carried from commit to commit by the matching,
    not by its `id`: the same `id` can belong to another mutant at the next commit.
  - Keep matching the reports of two commits in one step that also gets the git diff between
    them, so that task 13 can change it without touching the rest. The matching is not part of
    the IDs, so changing it needs no new fingerprint `VERSION`: a rebuild applies it to the
    whole archive.
  - A report's paths are relative to the directory the engine ran in: convert them with
    `repo_path` and the run's `run_dir` before fingerprinting.
  - Ingest doesn't fingerprint, so the archive can hold reports that `fingerprint_file`
    rejects: a file type without a grammar (such as `.vue`), or a mutant location outside the
    source. One such file must not stop the rebuild. Recommended: skip that file and name it in
    the summary.
  - `rebuild` in `crates/store/src/lib.rs`, whose module docs list how identities are carried,
    what is guaranteed and the limits. `lineage.rs` decides which run a run is compared with (that
    of the nearest earlier commit in the history), `history.rs` gives each result a mutant, and the
    matching step is `match_files` in `crates/ingest/src/matching.rs`.
  - Scope, decided after several reviews: only full and incremental runs of clean commits on the
    main branch (`--main-branch`) make up the history. Pull requests, `diff` runs and ephemeral
    runs are compared with it, and nothing continues from them. Following mutants through the
    pushes of a pull request, and finding them again after a squash or rebase, caused most of the
    findings of those reviews.
    - The price: the history of a mutant that a pull request adds starts at the merge. Decisions
      made on it before that (phase 3, triage) need another way to reach `main`.
    - It can be widened later without losing anything: the archive has all runs, and a rebuild
      applies the new rules to all of them.
  - Matching is a line diff and nothing else: same line, same history; changed line, new mutant.
    `crates/ingest/tests/fingerprint_properties.rs` checks both.
    - At first, mutants on changed lines were paired by the four tokens on each side of them, in five
      steps. That is a guess, since nothing in the reports says which mutant is the old one, and every
      change to a step broke other cases.
    - On the 14 reports of task 5, those steps added 65 matches from commit to commit (296,011
      instead of 295,946, 0.02%), and 41 from the first commit to the last (20,300 instead of
      20,259).
    - On the random histories of `crates/store/examples/simulation.rs` (447,191 results, with much
      harsher edits than real ones), 6,718 results go to a wrong mutant without them, and none if
      every line is unique. 2,229 are lost. With them, it was 38,145 and 1,890, since each match on a
      changed line counts as wrong. Even if a mutant on a changed line counted as the same one, as
      the simulation did at first, 15,957 were wrong with them.
    - The price: reformatting code, or moving it within a file, loses the history of its mutants.
      Ignoring the indentation in the line diff was tried and left out: it gained 14 matches on the 14
      reports (21 more, 7 fewer), and the simulation had 372 more wrong and 149 more lost results,
      counted as at first. A project that reformats often could look different, so measure on one
      before trying it again.
  - Checked on the 14 reports of task 5: 321,881 results, 295,946 of them of a mutant seen
    before, and 25,935 mutants. It took 3 s, and the database has 17 MB (about 1.2 MB per run).

**C: Handle partial runs**
- [x] **10. Run scope:** `--base <ref>` → changed files and line ranges; tell fresh results from
      reused ones – *needs 1, 8*
  - `crates/ingest/src/scope.rs`, whose module docs list the rules and the limits. The scope is
    taken like `git diff <ref>...HEAD`, with uncommitted changes, and only has files of the
    report. With `--base`, `--mode` defaults to `diff` unless the report says `incremental`.
  - `results.reused` is worked out by `rebuild`, so a better rule applies to old runs too. The
    scope is stored with the run and can't be changed.
  - For StrykerJS, its two markers decide, not the scope: it also tests mutants outside the diff
    again if their tests changed. The scope decides for engines without markers.
- [x] **11. Current-state merge** for partial (diff/incremental) runs: last known status and last
      tested commit per mutant – *needs 9, 10*
  - The table `current_state`, filled by `rebuild`. The rules are in
    `crates/store/src/current.rs`, and the module docs of `crates/store/src/lib.rs` list them with
    the guarantees and limitations.
  - It has the mutants the history has after the run on main that was recorded last among those
    nothing continues, except runs of commits that a merge led past. `diff` runs on main update
    them, but don't change which mutant is which. So the fresh results of a `diff` run on changed
    lines only count once a full or incremental run has the mutant: including them would mean
    matching `diff` runs with each other.
  - The status is that of the latest run that tested the mutant. A `reused` result only counts if
    no run tested it, and doesn't set the tested run.
  - On the 14 reports of task 5: a rebuild still takes 3 s, and the database has 18 MB.
- [x] **12. Retire mutants** whose code is gone or changed according to git – *needs 11*
  - `crates/store/src/retire.rs`, filled into `current_state` by `rebuild`. The rules and the limits
    are in the module docs of `crates/store/src/lib.rs`.
  - Each file of the state is compared between the commit that reported it last and the *head*: the
    commit of the tip, or of a later `diff` run that counts. "Changed" is what it means in the
    matching.
  - Only `current_state` changes, not the history, so a retired mutant can come back. If a revert
    restores the exact source of a file, `rebuild` finds its mutants again, those of the last
    processed run in the history with that source.
  - Where git can't tell (a shallow or partial clone, Git LFS), the mutants stay, and `rebuild`
    says for how many files and names the first.
  - On the 14 reports of task 5: 760 mutants leave the state, 120 of files deleted in #558 and 640
    of the files that #564 renamed (before task 13 followed renames). It then has the 23,153 mutants
    of the last report. The other tables don't change, and a rebuild still takes about 3 s.

**D: Follow mutants across files**
- [x] **13. Match across files:** pair the mutants left unmatched in files that were renamed,
      shrunk or deleted with those in files that are new or grew at the same commit –
      *needs 6, 9*
  - Two exact rules, after the mutants at the same path: `match_files` follows the renames that git
    reports (`Changes::renamed`), then moved blocks (`MovedBlocks` in `crates/ingest/src/lines.rs`):
    lines that follow each other, removed from one file and added to another, also with another
    indentation. The module docs of `matching.rs` have the rules and the limits.
  - No similarity scores: those failed within a file (task 9). Identical mutants are common across
    files (e.g. `?? []`), so the fuzzy key alone is not enough. A lost history is better than one
    passed to the wrong mutant.
  - Only files that git lists as changed take part. In partial reports, a missing file is not a
    deleted one (see task 10).
  - `current_state` follows renames, but not moved blocks, for changes that only a `diff` run
    covers. Those mutants are missing until the next full or incremental run.
  - On the 14 reports of task 5: the 640 mutants of the 20 files that #564 renamed match, and 888
    more through moved blocks, of 428 in #552, 208 in #556 and 160 in #565. The matches at the same
    path are unchanged. All blocks of 3 to 5 lines and a random sample of 30 places of the larger
    ones were reviewed: all were the same code, moved. A rebuild still takes about 3 s, `mutants`
    has 24,407 rows instead of 25,935, and `current_state` the same 23,153.

**E: Other platforms**
- [x] **14. CI on Windows and macOS** – *needs nothing, do it before 11*
  - CI runs the tests on Ubuntu, Windows and macOS, and Clippy also on Windows, since
    `crates/archive` and `crates/store` have code that is only built on Unix.
  - `.gitattributes` checks out `\n` on every system.
  - On Windows, `canonicalize()` returns `\\?\C:\…` and `gix` doesn't: canonicalize both sides
    before comparing paths.
  - `rebuild` fails on Windows while another process has `history.db` open, and leaves it as it
    was. That is a known limitation in `crates/store/src/lib.rs`, and the CLI says to close it.

Tasks 6 and 7 don't depend on group A and can be done in parallel.

**Known limitation:** code that moves into another file keeps its mutants' history only with a
whole renamed file, or in a block that is clear enough (task 13). Code that moves within a file
loses it.

**Crates:** `serde`, `serde_json`, `tree-sitter`, `tree-sitter-javascript`,
`tree-sitter-typescript`, `rusqlite`, `gix`, `clap`, `anyhow`/`thiserror`, `sha2` or `blake3`

**Done when:** the same mutant is reliably recognized across real commits, and the
stability test reports a match rate you trust.

---

## Phase 2 – Second source: C# (Stryker.NET)

The second source was meant to be Python with irradiate, which didn't pass its check. The phase only has
to prove that another language and engine fit, so it doesn't depend on Python.

**Tasks**
- [x] Validate irradiate on a real Python project first (maturity, report completeness,
      `--diff main` behavior)
  - Checked version 0.4.3 on itsdangerous and humanize. **It doesn't work out:** with a `src/`
    directory, its reports have wrong paths and no sources, 10–37% of its survivors are really killed,
    and about 1–2% of the mutants time out at random. It had no commit since April 2026. See
    `tools/python-engine-check/README.md`.
- [x] Validate Stryker.NET on a real C# project
  - Checked version 5.2.0 on GuardClauses. **It works:** two runs gave the same results, and all 281
    results that could be checked without it were right. See `tools/dotnet-engine-check/README.md`.
- [x] Add `tree-sitter-c-sharp`, define a small per-language trait
      (how to find the enclosing function, how to map a location to a node)
  - The trait is `Language` in `crates/ingest/src/language.rs`, with one implementation for
    JavaScript and TypeScript and one for C#. A language is a grammar, its line terminators, its
    function names and its extensions. `locate.rs` does the rest for all of them.
  - The IDs of JavaScript and TypeScript didn't change. The C# rules decide stored IDs too: its
    names are listed in the docs of `language/csharp.rs`, and the grammar test has C# cases.
  - Checked with a real report of Stryker.NET 5.2.0 on a small sample: all 75 mutants of a file with
    non-ASCII code, a byte order mark and CRLF are at a node with exactly their code. Stryker.NET
    reads the source without the byte order mark.
  - **A `#line` directive renumbers the lines in Stryker.NET's reports** (it uses
    `GetMappedLineSpan`). The report doesn't say which lines of the source they are, so such a
    file has no fingerprints, and `rebuild` skips it and names it.
  - The property tests run on generated C# too. They showed that the guarantee for several
    functions that move together doesn't cover braces on their own lines, which C# usually has:
    functions with the same body can lose the history of mutants. It is a known limitation in
    `matching.rs`. How much that costs on real code needs measuring on real reports.
- [x] Ingest Stryker.NET reports, with a small mapping per engine next to the ingest core
  - Its paths of mutated files are absolute: make them relative to the repo root, as for test files.
  - With `--since`, mutants it didn't test are `Ignored`, with the `statusReason` "Removed by since
    filter". They are "not tested this run" (key decision 3), not a new status.
  - The scope can't tell which results are fresh: it tests all mutants of a changed file, and those whose
    tests changed. Its `statusReason` can.
  - The mapping is `crates/ingest/src/engine/stryker_net.rs`. It is applied when a report is parsed,
    so `ingest` and `rebuild` didn't change for it. The archive keeps the report as it was. The one
    addition to the core: a result can say itself whether it was reused (`Mutant::reused`).
  - The `projectRoot` of Stryker.NET is the directory of the mutated project, not the one it ran in.
    So the run directory of its reports is where that one is.
  - `--mutate` can put a placeholder in place of an excluded file, which `ingest` refused. It is left
    out.
  - Checked with real reports of Stryker.NET 5.2.0, see `fixtures/stryker-net-sample`. They also
    showed that its disk baseline finds no file: it looks for relative paths, but writes absolute
    ones.
- [ ] Wrapper mode `mutrends run -- <engine cmd>` with engine presets
      (StrykerJS, Stryker.NET: report path, scope from arguments)
  - Close a gap of explicit ingest (task 8): it reads the git state after the engine ran, so a
    change to a file the report has no source for (a helper, a configuration) that is made or
    undone in between goes unnoticed, and the dirty flag or even the commit can be wrong. The
    wrapper has to capture the state before the run and hand it to `ingest`, which captures it
    itself today. Decide what to do if the state has changed by the end of the run (e.g. mark the
    run ephemeral).
  - Never ingest a report from before the run: an engine may write none if there is nothing to mutate,
    as irradiate does.
  - Stryker.NET writes each report to a new directory, `StrykerOutput/<date-time>/reports/`, unless
    `--output` is given.
  - `--since:main` of Stryker.NET compares with the tip of `main`, but `--base` with the merge base.
    Pass the merge base's commit ID, or warn.
- [ ] Review the abstraction and refactor where needed
  - The rules of StrykerJS for reused results are still in `crates/ingest/src/scope.rs`, not in a
    mapping next to the one of Stryker.NET.

**Done when:** a new engine/language only needs a new tree-sitter grammar and, at most,
a small mapping layer – the ingest core is untouched.

---

## Phase 3 – Statistics (the core value)

**Mutant lifecycle** (needs only status – works with every engine)
- [ ] **Test regressions:** killed → survived while the mutated code is unchanged
      = a test was deleted or weakened. Flag it.
- [ ] **Survivor age:** how many runs/days a mutant has survived (test debt);
      new survivors in a PR vs. old ones
- [ ] **Flaky mutants:** same fingerprint, same code, different outcomes → flaky tests
- [ ] Trends: mutation score (from merged current state), run time
  - `current_state` (task 11) only has the state after the last run. Scores over time need the
    state after each run.

**Test-suite insights** (needs `killedBy` / `coveredBy`)
- [ ] **Kill matrix:** which test kills which mutant
- [ ] Tests that never kill anything (likely assertion-free)
- [ ] Redundant tests (only kill mutants others already kill)
- [ ] Cost per kill (slow tests that rarely kill)

**Patterns & risk**
- [ ] Which mutation kinds survive most often (per project, per directory)
- [ ] Persistently poorly tested files and functions
- [ ] **Hotspots:** git churn × survival rate per file/function
- [ ] Optional/experimental: do files with survivors get more "fix" commits later?

**Triage**
- [ ] Persist decisions per fingerprint: *equivalent* / *won't fix* / *accepted*,
      so they survive across runs and refactors
  - A mutant that a pull request adds gets its history at the merge (task 9), so a decision made
    in the pull request has to be carried over to `main`.
- [ ] Optional: LLM-suggested equivalence verdicts (suggestion only, human decides)

**Shared history**
- [ ] `mutation-history` git branch backend (one file per run, append-only)
- [ ] `mutrends sync`: pull the archive branch, rebuild SQLite

**CLI**
- [ ] Compare two runs or two commits
- [ ] `--json` output for every command, with a version of the format: other surfaces, such as
      the editor extension, depend on it

**Distribution** (install without a Rust toolchain)

GitHub Releases are the only channel at first, to keep the maintenance small. Others can follow from
the same binaries (see "Later / optional").
- [ ] Release binaries for Linux, macOS and Windows on GitHub when a tag is pushed – *needs CI on
      all three (task 14)*
  - Use `dist`, which generates the release workflow and install scripts (check first how actively
    it is maintained). Otherwise an own build matrix.
  - Linux: link statically with musl, so that they also run on Alpine and older distributions.
  - Pack the Linux and macOS binaries as tar archives and check that they are still executable
    after the download: `actions/upload-artifact` drops the executable bit by default.

This depends on nothing else in this phase.

**Avoid:** per-author metrics. Per-module and per-PR are the useful levels.

**Done when:** regressions, flaky mutants and survivor age are visible for a real
project across many commits, two runs can be compared, and the CLI can be installed without a
Rust toolchain.

---

## Phase 4 – Surfaces & revert mutants

**Surfaces**
- [ ] GitHub Action: engine run → `mutrends ingest` → push to `mutation-history` branch
  - It installs the CLI from the GitHub release, so that CI needs no install step of its own.
- [ ] PR comment: new survivors, test regressions, old debt
- [ ] Editor integration: check the **Mutation Server Protocol (MSP)** used by
      Stryker's VS Code plugin before building an own protocol
- [ ] VS Code extension that uses the installed CLI – *needs the release binaries and `--json`
      (phase 3)*
  - One package for all platforms, without the CLI. It looks for `mutrends` in a setting, then on
    the `PATH`. If there is none, it says so and links to the installation.
  - The setting has `"scope": "machine"`, so that a cloned repository can't choose which program
    runs.
  - Only call the CLI with `--json`, never read `history.db`: its schema changes with `DB_VERSION`.
  - Check that the CLI is recent enough for the extension, and ask for an update if not.
  - The CLI reports a database or an archive of another version in its `--json` output. For an older
    database, offer a `rebuild`; for a newer database or archive, offer an update of the CLI.
  - A `rebuild` needs the name of the main branch, or the history is empty where it isn't `main`.
    Today it is only an argument (`--main-branch`): store it, in a project setting or in the
    database.
  - Run where the repository is (`"extensionKind": ["workspace"]`), for SSH, WSL and containers. The
    CLI has to be installed there.
  - Publish to the Marketplace only at first.
- [ ] Show trends and survivor age inline

**Revert mutants** (small own engine)
- [ ] For each changed line in a diff, generate a mutant that restores the old version
- [ ] Run the test command; if no test fails, the new behavior isn't tested at all
- [ ] Store results in the same history (fingerprint + mutation kind `revert`)
- [ ] Rust practice: temp-dir isolation (`tempfile`), timeouts, parallelism (`rayon`)

**Done when:** results are usable without a terminal, and revert mutants run on a real diff.

---

## Later / optional
- More sources:
  - Python with pytest-gremlins: it writes the format itself, and its report can be archived unchanged.
    It has no `replacement`, which the fingerprints need (see `tools/python-engine-check/README.md`).
  - cargo-mutants (own `outcomes.json` format → adapter), which could run on mutrends itself
  - Stryker4s, PIT (the format needs a third-party plugin)
- History backfill: run an engine on past commits to seed the history
- Survivor-first ordering: feed history back to engines (via line ranges / filters)
  to run likely survivors first
- Adaptive operator selection: suggest skipping mutation kinds that are always killed
- Hosted HTML report with history views (reuse mutation-testing-elements web components)
- More ways to install, once users ask for them:
  - npm package (`npx mutrends`), probably the first one, since users of StrykerJS have Node already
    and could pin the version in `package.json`. A small main package with one package per platform
    as `optionalDependencies` needs no postinstall script, but its own build step: the npm installer
    of `dist` downloads the binary after the install. Without optional dependencies
    (`npm ci --omit=optional`), there is no binary, which needs a clear error.
  - VS Code extension with the CLI bundled, if installing it separately puts users off. It needs one
    package per platform, also for Alpine (`alpine-x64`, `alpine-arm64`), packaged on Linux or macOS
    to keep the binary executable. If another CLI is installed too, use the newer one, or they keep
    replacing each other's `history.db`.
  - Open VSX, for the editors based on VS Code that can't use the Marketplace
  - PyPI wheel (once there is a Python source), Homebrew, Scoop, winget
  - `cargo binstall mutrends`: also needs the crates on crates.io, and for that, their dependencies
    on each other need a version, not only a `path`.

---

## Engines used

| Language | Engine | Why | Notes |
|----------|--------|-----|-------|
| JS/TS | StrykerJS | Most mature, writes the schema natively, per-test coverage | `--incremental`, `--mutate file:5-7` for diff-style runs |
| C# | Stryker.NET | Mature, writes the schema natively, `coveredBy` and `killedBy` | `--since:<commit>` for diff runs. Checked (phase 2) |
| Python (not used) | irradiate | Rust-based, `--diff main`, Stryker schema v2 JSON | Checked, not usable (phase 2) |
| Python (later) | pytest-gremlins | Writes the schema itself, `killedBy` | No `replacement`, few mutators |
| Python (not used) | cosmic-ray | Established | Slow, and its third-party adapter widens the locations to whole lines |
| Python (not used) | mutmut | Most established | No JSON export found (HTML only) |

## References
- mutation-testing-elements / report schema: https://github.com/stryker-mutator/mutation-testing-elements
- StrykerJS incremental mode: https://stryker-mutator.io/docs/stryker-js/incremental/
- Stryker VS Code plugin & MSP: https://stryker-mutator.io/blog/vscode-plugin/
- Stryker.NET: https://github.com/stryker-mutator/stryker-net
- pytest-gremlins: https://github.com/mikelane/pytest-gremlins
- irradiate: https://github.com/nwyin/irradiate
- cosmic-ray adapter: https://pypi.org/project/cosmic-ray-to-mutation-elements-adapter/
- bough (comparison, tree-sitter based): https://github.com/CodeEnPlace/bough
- mewt (comparison, Trail of Bits): https://blog.trailofbits.com/2026/04/01/mutation-testing-for-the-agentic-era/
- Meta ACH (LLM equivalence detection): https://arxiv.org/abs/2501.12862
- dist (release binaries and installers): https://github.com/axodotdev/cargo-dist
- Shipping a CLI's binaries through npm: https://blog.sentry.io/publishing-binaries-on-npm/
