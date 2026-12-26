CREATE TABLE commits (
  id INTEGER PRIMARY KEY,
  sha TEXT NOT NULL UNIQUE
) STRICT;

-- Parents may have no run, so no reference to commits.
CREATE TABLE commit_parents (
  commit_id INTEGER NOT NULL REFERENCES commits,
  position INTEGER NOT NULL,
  parent_sha TEXT NOT NULL,
  PRIMARY KEY (commit_id, position)
) STRICT, WITHOUT ROWID;

-- `id` follows the order the runs were recorded in.
CREATE TABLE runs (
  id INTEGER PRIMARY KEY,
  archive_id TEXT NOT NULL UNIQUE,
  commit_id INTEGER NOT NULL REFERENCES commits,
  base_run_id INTEGER REFERENCES runs,     -- the run it was compared with, always one in_history
  recorded_at_ms INTEGER NOT NULL,
  started_at_ms INTEGER,
  duration_ms INTEGER,
  branch TEXT,
  ephemeral INTEGER NOT NULL,
  in_history INTEGER NOT NULL,             -- a full or incremental run of a clean commit
                                           -- on the main branch
  engine TEXT NOT NULL,
  engine_version TEXT,
  mode TEXT NOT NULL,                      -- full, diff or incremental
  origin TEXT NOT NULL,                    -- ci or local
  run_dir TEXT NOT NULL
) STRICT;

CREATE TABLE files (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE                -- relative to the top of the work tree
) STRICT;

-- `id` only holds within one database. To refer to a mutant from outside, use its first run and
-- its fingerprint. A mutant whose first run is not in_history has no other runs: it gets a new row
-- when the main branch has it.
CREATE TABLE mutants (
  id INTEGER PRIMARY KEY,
  first_run_id INTEGER NOT NULL REFERENCES runs,
  fingerprint BLOB NOT NULL,               -- its id in that first run
  mutator TEXT NOT NULL,
  replacement TEXT,
  description TEXT,
  UNIQUE (first_run_id, fingerprint)
) STRICT;

-- One row per mutant and run, with the status the report has. A reused result was taken over from
-- an earlier run of the engine: it is no observation of this run.
CREATE TABLE results (
  run_id INTEGER NOT NULL REFERENCES runs,
  mutant_id INTEGER NOT NULL REFERENCES mutants,
  file_id INTEGER NOT NULL REFERENCES files,
  status TEXT NOT NULL,
  reused INTEGER NOT NULL,
  start_line INTEGER NOT NULL,
  start_column INTEGER NOT NULL,
  end_line INTEGER NOT NULL,
  end_column INTEGER NOT NULL,
  PRIMARY KEY (run_id, mutant_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX results_by_mutant ON results (mutant_id, run_id);

CREATE TABLE skipped_files (
  run_id INTEGER NOT NULL REFERENCES runs,
  path TEXT NOT NULL,
  mutants INTEGER NOT NULL,
  reason TEXT NOT NULL
) STRICT;

-- What is known about each mutant that the history of the main branch has after the tip (see
-- lib.rs). That isn't always the last run, and mutants that only a diff run has are missing. So are
-- those whose code git shows to be gone or changed.
CREATE TABLE current_state (
  mutant_id INTEGER PRIMARY KEY REFERENCES mutants,
  reported_run_id INTEGER NOT NULL,        -- the last run that has it, of those the state is made of
                                           -- (the chain, see lib.rs): its result has the file and
                                           -- the location
  status TEXT NOT NULL,
  tested_run_id INTEGER,                   -- the run the status is from, or NULL if none of the
                                           -- runs that count observed it (see lib.rs)
  FOREIGN KEY (reported_run_id, mutant_id) REFERENCES results (run_id, mutant_id),
  FOREIGN KEY (tested_run_id, mutant_id) REFERENCES results (run_id, mutant_id)
) STRICT;
