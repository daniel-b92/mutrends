# Task 12: retire mutants whose code is gone or changed

## Context

`current_state` (task 11) has every mutant that the history has after the tip. Some of those no
longer exist:

- mutants of deleted (or renamed) files,
- mutants of a file that has none left, since StrykerJS then leaves it out of its report,
- mutants on lines that changed at a commit that only a `diff` run covers.

The reason is that a file missing from a report proves nothing (key decision 3 of the roadmap). Git
does know. After this task, a mutant leaves `current_state` when git shows that its code is gone or
changed, and only then. Scores computed from the table (phase 3) then no longer count dead code.

## Decisions

1. **Only `current_state` changes, not the history.** Retiring is a filter when the table is
   written. `History`, the matching, `mutants` and `results` stay as they are. So a `diff` run can
   retire a mutant without affecting which mutant is which on `main`, and a mutant comes back by
   itself after a revert, with its old number.
2. **Compare with the *head*:** the newest commit that the state covers. Normally that is the tip's
   commit, or that of a later `diff` run on `main` that counts.
   - Candidates are the tip and the `diff` runs that count and come after the runs of the tip's
     commit.
   - Those whose commit is an ancestor of another candidate's are left out. Of the rest, the one
     recorded last wins. This is the rule for the tip, so `git pull` merges and late ingests work
     the same way.
   - Not the repository's `HEAD`: the same archive, repository and main branch must keep giving the
     same rows.
3. **"Changed" means what it means in the matching:** a mutant stays if all its lines are unchanged
   and still together (`Unchanged` in `crates/ingest/src/lines.rs`). No second definition.
4. **When git can't tell, the mutant stays,** and the summary says so. See the table.
5. **No list of retired mutants.** They still have their `results`. A count would mislead, since
   mutants that a full run replaces leave the state without being "retired".

### The rule

For each file in the state after the tip, let `reported` be the commit of the run that reported it
last (`Known::run`). Compare `reported` with the head:

| Git shows | Mutants of the file |
|---|---|
| Same commit, or the path is in none of the lists of `Changes` | stay |
| Path in `Changes::deleted` | all retired |
| Path in `Changes::modified`, and the file at `reported` equals the report's source | those on changed lines retired |
| Path in `Changes::modified`, but the file at `reported` differs from the report's source (LFS or another git filter) | stay, unchecked |
| A commit, tree or file is missing or unreadable (shallow or partial clone, damage), or the path is no regular file at the head | stay, unchecked |

- The check against the report's source matters: with LFS, git has a pointer instead of the code, and
  a line diff would retire everything.
- CRLF and a byte order mark are no change, as in `normalized` in `crates/ingest/src/ingest.rs`.
- Only the two ends are compared. A line that changed and changed back in between is unchanged.
- A deleted file needs no file content, so it also works in a partial clone.

## Changes

### 1. `crates/ingest/src/git.rs`: read a file at a commit
- Add `Commits::file(commit, path) -> Result<Option<Vec<u8>>, GitError>`. `None` if the repository
  doesn't have the commit, or the file's content, or if the path is no regular file there.
- `base()` already walks the trees like that, in its `source` closure. Move the walk to a shared
  private function. `base()` must keep its `MissingObject` error.
- `Commits::changes` can be used as it is. It lists renames as deleted and added.

### 2. `crates/ingest/src/matching.rs`: which mutants are on unchanged lines
- Add a public function that takes the `Mutants` of a file and another `Source`, and returns for each
  mutant whether its lines are unchanged. Same hash: all are. Else
  `Unchanged::between(..).after(place.first_line..=place.last_line).is_some()`, as in
  `match_unchanged_lines`.
- Add a way to compare two `Source`s without a byte order mark. Strip it on both sides before the
  line diff too, or the first line counts as changed.
- `match_files` doesn't change.

### 3. `crates/store/src/lineage.rs`: the head
- Add `Lineage::head: Option<usize>`, a run, following decision 2.
- Move the part of `Commits::tip` that drops ancestors into a function that both use.
- Whether a `diff` run counts, and after which run of the chain, is decided in `Timeline::new`
  (`guessed`, base in the chain, `follows`, else the base). Move that decision into a method of
  `Lineage`, used by `Timeline::new` and by the head, so that they can't disagree.

### 4. `crates/store/src/history.rs`
- Replace `mutants_after` with an iterator over the files after the tip: path, run, source,
  fingerprints and mutant numbers.

### 5. New `crates/store/src/retire.rs`
- Applies the table above: takes a file, the runs, the head and `Option<&Commits>`, and says which
  mutants stay, or why the file could not be checked. No SQL.
- Call `Commits::changes` once per `reported` commit and keep the result. Most files are reported by
  the tip, so there are few such commits. Read contents only for modified files.
- Errors never stop the rebuild, as for `changes` in `fill` today.

### 6. `crates/store/src/lib.rs` and `schema.sql`
- `fill` and `write_current`: write only the mutants that stay. `Summary::current` and
  `never_tested` then count only those.
- Add `Summary::unchecked`: the path and the reason of each file that differs in commit but could not
  be checked. Leave it empty if `rebuild` gets no repository, since the caller chose that.
- Raise `DB_VERSION` to 5. Update the comment on `current_state` in `schema.sql`.
- Module docs:
  - "Which mutants": describe the head and the rule.
  - The guarantee "every mutant that the history has after the tip is in `current_state` once" gets
    the exception.
  - Remove the limitation "Mutants of deleted files … stay".
  - Add the limitations below.

### 7. `crates/cli/src/main.rs`
- One warning on stderr if `unchecked` isn't empty: how many files, and the first with its reason,
  like the one for `unreadable`. For missing commits, say that a shallow clone needs more history.

### 8. Docs
- `README.md`: replace "Mutants of deleted code aren't removed yet", and say that new mutants on
  changed lines appear with the next full or incremental run.
- `ROADMAP.md`: tick task 12, with short notes in the style of task 11.
- `CLAUDE.md`: add `retire.rs` to the section on the order of the runs.

## Known limitations to document

- Between a `diff` run that changes lines and the next full or incremental run, the old mutants are
  gone and the new ones are not in the state yet.
- A line diff can take one of two identical lines for the other, as in the matching.
- A mutant whose line stays but whose node type changes, because of new code before it, stays until
  a full or incremental run reports the file.
- If the engine stops mutating a file that still exists (other `mutate` patterns), its mutants stay as
  long as their lines do. Git can't show that.
- If a changed file only starts to use a git filter such as LFS after its last report, its mutants
  are retired.
- If the main branch dropped a commit (a force push) and a `diff` run of it was recorded last, that is
  the head until a later run.
- A renamed file loses its mutants, until task 13.

## Tests

Follow `CLAUDE.md`: a property for each rule, which must fail without the change.

**Property, in `crates/store/tests/current_state_properties.rs`.** The commits there have no files
today. Give the shared repository deterministic content, so that it is still built only once:
- Commit `i` changes line `i` of `lines.js` and deletes `gone{i}.js`. A merge has the changes of both
  parents, so whether code still exists follows from the ancestors.
- Runs in the history report the files as they are at their commit. Some leave out `lines.js`, as an
  engine does with a file without mutants. Add that choice to `Case`.
- Keep `a.js` as it is, and limit the queries for the tip and the tested runs to it.
- Rules, if one commit that counts contains all others that count:
  - no row is of code that is gone or changed at that commit,
  - every mutant the history has after the tip whose code is still there has a row.
- Several such commits (the one recorded last wins) are covered by unit tests of `lineage.rs`.

**Examples, in a new `crates/store/tests/retire.rs`** with real repositories (move the `git` helper
of the property test to `tests/common`, and let `History` rebuild with a repository):
- a deleted file, a renamed file, a file whose last mutant went away
- a file that a run leaves out but that didn't change: its mutants stay
- a `diff` run after the tip that changes one line of two, with and without the file in its report
- a `diff` run that is ingested late, or is of a pull request, another branch or a dirty tree:
  retires nothing
- a revert of the deletion: the mutant is back with the same number
- two engines and two run directories, where only one ran again
- CRLF and a byte order mark, and a file whose content in git isn't the report's source
- commits the repository doesn't have: everything stays, and `unchecked` names the files

**Unit tests:** the head in `lineage.rs` (linear, `git pull` merge, late and guessed `diff` runs, a
dropped commit), the new function in `matching.rs`, and `Commits::file` in
`crates/ingest/tests/git_context.rs`.

**CLI, in `crates/cli/tests/rebuild.rs`:** ingest, delete a file, ingest again, and check the
`current:` line. Also the warning for a missing commit.

## Order of work

One PR, as for the other tasks. Each step compiles and passes on its own:

1. `Commits::file` and the function in `matching.rs`, with their tests.
2. `Lineage::head` and the shared rule for `diff` runs that count. No change of behavior.
3. The property, extended first, so that it is seen to fail.
4. `retire.rs`, the changes in `history.rs` and `lib.rs`, `DB_VERSION`, and the examples.
5. The CLI warning and the docs.

## Verification

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
PROPTEST_CASES=20000 cargo test --release -p mutrends-store --test current_state_properties
PROPTEST_CASES=20000 cargo test --release -p mutrends-ingest --test fingerprint_properties
```

- **The matching must not change:** save the simulation before step 1 and compare at the end. There
  must be no difference.
  ```sh
  cargo run --release -p mutrends-store --example simulation -- save target/before.txt
  cargo run --release -p mutrends-store --example simulation -- compare target/before.txt
  ```
- **On real data:** rebuild the 14 reports of task 5 with their repository, before and after. All
  tables except `current_state` must be the same. Look at a sample of the retired mutants, which should
  be those of files deleted or renamed in #552 to #564. Compare the time (3 s today) and note both in
  the roadmap. These reports are not in the repository. If they are no longer there, collect them again
  with `tools/stability-test/`.
