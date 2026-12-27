//! Goes through the runs and gives every result a mutant. No SQL.
//!
//! After each run in the history, it keeps the mutants of each file, by engine and path. A run
//! starts from those of its base. See the module docs of the crate for the rules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use mutrends_archive::{Mode, RunMetadata};
use mutrends_ingest::fingerprint::{Fingerprint, MutantId, fingerprint_file};
use mutrends_ingest::git::Changes;
use mutrends_ingest::ingest::repo_path;
use mutrends_ingest::matching::{self, Mutants, Source, SourceHash, match_files};
use mutrends_ingest::report::{FileResult, Location, Mutant, MutantStatus, Report};
use mutrends_ingest::scope::Reuse;

/// What a run adds to the history.
pub(crate) struct Placed {
    /// The mutants no earlier run had. They are numbered on from those of the runs before.
    pub new_mutants: Vec<NewMutant>,
    pub files: Vec<PlacedFile>,
    pub skipped: Vec<SkippedFile>,
}

/// A mutant as the first run that has it describes it.
pub(crate) struct NewMutant {
    pub fingerprint: MutantId,
    pub mutator: String,
    pub replacement: Option<String>,
    pub description: Option<String>,
}

pub(crate) struct PlacedFile {
    /// Relative to the top of the work tree.
    pub path: String,
    pub results: Vec<PlacedResult>,
}

pub(crate) struct PlacedResult {
    /// The number of the mutant, from 0.
    pub mutant: usize,
    pub status: MutantStatus,
    /// Whether the run took the result over from an earlier one.
    pub reused: bool,
    pub location: Location,
}

/// A file of a report that is not in the history.
pub(crate) struct SkippedFile {
    pub path: String,
    pub mutants: usize,
    pub reason: String,
}

/// A file as the last run in the history that has it reported it.
pub(crate) struct Known {
    /// That run.
    pub run: usize,
    pub source: Rc<Source>,
    pub fingerprints: Rc<Vec<Fingerprint>>,
    /// What the fingerprints were computed from.
    shapes: Rc<Vec<Shape>>,
    /// The number of each mutant, in the order of `fingerprints`.
    pub mutants: Vec<usize>,
}

impl Known {
    /// The file without the mutants in `gone`.
    fn without(&self, gone: &HashSet<usize>) -> Self {
        let stays: Vec<usize> = (0..self.mutants.len())
            .filter(|&i| !gone.contains(&self.mutants[i]))
            .collect();
        Self {
            run: self.run,
            source: self.source.clone(),
            fingerprints: Rc::new(stays.iter().map(|&i| self.fingerprints[i]).collect()),
            shapes: Rc::new(stays.iter().map(|&i| self.shapes[i].clone()).collect()),
            mutants: stays.iter().map(|&i| self.mutants[i]).collect(),
        }
    }
}

/// The fields of a mutant that its fingerprint is computed from.
#[derive(Clone)]
struct Shape {
    location: Location,
    mutator: String,
    replacement: Option<String>,
    description: Option<String>,
}

impl Shape {
    fn of(mutant: &Mutant) -> Self {
        Self {
            location: mutant.location,
            mutator: mutant.mutator_name.clone(),
            replacement: mutant.replacement.clone(),
            description: mutant.description.clone(),
        }
    }

    fn fits(&self, mutant: &Mutant) -> bool {
        self.location == mutant.location
            && self.mutator == mutant.mutator_name
            && self.replacement == mutant.replacement
            && self.description == mutant.description
    }
}

/// The files, by path.
type Files = BTreeMap<Rc<str>, Rc<Known>>;

/// What a run leaves to those that continue it: the files of each engine.
type State = BTreeMap<Rc<str>, Files>;

/// A file of the run that is being added.
struct Current {
    path: String,
    source: Rc<Source>,
    file: FileResult,
    fingerprints: Rc<Vec<Fingerprint>>,
    shapes: Rc<Vec<Shape>>,
    /// The number of each mutant that has been found.
    mutants: Vec<Option<usize>>,
}

/// What a full or incremental run says about the mutants of the base that have no partner in it.
struct Rest<'a> {
    run_dir: &'a str,
    /// The files of the report that can be used.
    reported: &'a HashSet<String>,
    skipped: &'a [SkippedFile],
    changes: Option<&'a Changes>,
}

impl Rest<'_> {
    /// Whether such a mutant may still be in the file that the base has at `path`. It isn't if the
    /// report has the file, or if git lists the file as changed and the report leaves it out, since
    /// engines do that with a file that has no mutants left.
    fn may_be_left_at(&self, path: &str) -> bool {
        let mut now = path;
        let mut changed = false;
        if let Some(changes) = self.changes {
            let renamed = changes.renamed.iter().find(|rename| rename.from == path);
            let has = |paths: &[String]| paths.iter().any(|changed| changed == path);
            if let Some(renamed) = renamed {
                now = &renamed.to;
            } else if has(&changes.deleted) {
                return false;
            }
            changed = renamed.is_some() || has(&changes.modified);
        }
        if self.reported.contains(now) {
            return false;
        }
        // The report has nothing to say about a file that was skipped or is outside its directory.
        let skipped = self.skipped.iter().any(|file| file.path == now);
        !changed || skipped || !Path::new(now).starts_with(self.run_dir)
    }
}

/// The history of the runs added so far.
pub(crate) struct History {
    mutants: usize,
    /// How many runs that are still to come continue each run.
    continued_by: Vec<usize>,
    /// The state after each run that a run to come continues.
    states: HashMap<usize, Rc<State>>,
    /// The mutants of the runs in the history by engine, path and source, each with its
    /// [`Fingerprint::same_source_key`].
    sources: HashMap<(String, String, SourceHash), HashMap<MutantId, usize>>,
}

impl History {
    /// A history of runs with these bases. The state after `tip` is kept, for
    /// [`History::files_after`].
    pub(crate) fn new(bases: &[Option<usize>], tip: Option<usize>) -> Self {
        let mut continued_by = vec![0; bases.len()];
        for &base in bases.iter().flatten().chain(&tip) {
            continued_by[base] += 1;
        }
        Self {
            mutants: 0,
            continued_by,
            states: HashMap::new(),
            sources: HashMap::new(),
        }
    }

    /// Adds the run at position `run`, which continues `base`. The base must have been added.
    /// `changes` are the files that differ between the two commits. Only a run that is
    /// `in_history` leaves anything to later ones, and its report must have all mutants of its
    /// files.
    pub(crate) fn add(
        &mut self,
        run: usize,
        in_history: bool,
        base: Option<usize>,
        metadata: &RunMetadata,
        report: Report,
        changes: Option<&Changes>,
    ) -> Placed {
        let engine = metadata.engine.name.as_str();
        let inherited = base.map(|base| self.take_state(base)).unwrap_or_default();
        let no_files = Files::new();
        let known = inherited.get(engine).unwrap_or(&no_files);

        let reuse = Reuse::of(&report, metadata.mode, metadata.scope.as_deref());
        let mut skipped = Vec::new();
        let mut current = read_files(&metadata.run_dir, report, known, &mut skipped);
        let mut taken = find_in_base(&mut current, known, changes);
        // Where the base has each mutant.
        let in_base: HashMap<usize, &str> = known
            .iter()
            .flat_map(|(path, file)| file.mutants.iter().map(|&mutant| (mutant, &**path)))
            .collect();
        let reported: HashSet<String> = current.iter().map(|file| file.path.clone()).collect();
        let rest = Rest {
            run_dir: &metadata.run_dir,
            reported: &reported,
            skipped: &skipped,
            changes,
        };
        for file in &mut current {
            // A mutant that the base has at another path is there, not here, unless the report shows
            // that it's gone from there. One that a partial report leaves out may still be there too,
            // on another line than in the earlier run.
            let path = file.path.clone();
            let elsewhere = |mutant| {
                let at = in_base.get(&mutant);
                at.is_some_and(|&at| {
                    metadata.mode == Mode::Diff || at != path && rest.may_be_left_at(at)
                })
            };
            self.find_by_source(file, engine, elsewhere, &mut taken);
        }

        let mut new_mutants = Vec::new();
        let mut files = Vec::with_capacity(current.len());
        for file in &mut current {
            let mut results = Vec::with_capacity(file.file.mutants.len());
            for (i, mutant) in file.file.mutants.iter().enumerate() {
                let number = *file.mutants[i].get_or_insert_with(|| {
                    new_mutants.push(NewMutant {
                        fingerprint: file.fingerprints[i].id,
                        mutator: mutant.mutator_name.clone(),
                        replacement: mutant.replacement.clone(),
                        description: mutant.description.clone(),
                    });
                    self.mutants += 1;
                    self.mutants - 1
                });
                taken.insert(number);
                results.push(PlacedResult {
                    mutant: number,
                    status: mutant.status,
                    reused: reuse.is_reused(&file.path, mutant),
                    location: mutant.location,
                });
            }
            files.push(PlacedFile {
                path: file.path.clone(),
                results,
            });
        }

        if in_history {
            self.remember(run, engine, &inherited, current);
        }
        Placed {
            new_mutants,
            files,
            skipped,
        }
    }

    /// The files the history has after the run `tip`, as engine, path and file. `tip` is the one
    /// given to [`History::new`], and it must have been added.
    pub(crate) fn files_after(&self, tip: usize) -> impl Iterator<Item = (&str, &str, &Known)> {
        self.states[&tip].iter().flat_map(|(engine, files)| {
            let files = files.iter();
            files.map(move |(path, file)| (&**engine, &**path, &**file))
        })
    }

    fn take_state(&mut self, base: usize) -> Rc<State> {
        self.continued_by[base] -= 1;
        let state = if self.continued_by[base] == 0 {
            self.states.remove(&base)
        } else {
            self.states.get(&base).cloned()
        };
        state.expect("a base is a run in the history that was added before")
    }

    /// Looks for the mutants the base doesn't know in the last run in the history that had the file
    /// with the same source. That finds those again that a revert brings back.
    ///
    /// No mutant is found that is in `taken` or that is `elsewhere`.
    fn find_by_source(
        &self,
        file: &mut Current,
        engine: &str,
        elsewhere: impl Fn(usize) -> bool,
        taken: &mut HashSet<usize>,
    ) {
        if file.mutants.iter().all(Option::is_some) {
            return;
        }
        let key = (engine.to_string(), file.path.clone(), file.source.hash());
        let Some(known) = self.sources.get(&key) else {
            return;
        };
        for (mutant, fingerprint) in file.mutants.iter_mut().zip(file.fingerprints.iter()) {
            if mutant.is_none()
                && let Some(&found) = known.get(&fingerprint.same_source_key)
                && !elsewhere(found)
                && taken.insert(found)
            {
                *mutant = Some(found);
            }
        }
    }

    /// Keeps what later runs need of the run `run`.
    fn remember(&mut self, run: usize, engine: &str, inherited: &State, current: Vec<Current>) {
        let mut state = inherited.clone();
        let files = state.entry(engine.into()).or_default();
        // A mutant is at one path at a time. One that the report has at another path than the base
        // is gone from the old one, whose file the report doesn't have. A file without any left is
        // dropped.
        let here: HashSet<usize> = current
            .iter()
            .flat_map(|file| file.mutants.iter().flatten().copied())
            .collect();
        let reported: HashSet<&str> = current.iter().map(|file| file.path.as_str()).collect();
        files.retain(|path, known| {
            if reported.contains(&**path) || !known.mutants.iter().any(|m| here.contains(m)) {
                return true;
            }
            *known = Rc::new(known.without(&here));
            !known.mutants.is_empty()
        });
        for file in current {
            let mutants: Vec<usize> = file.mutants.into_iter().flatten().collect();
            let keys = file.fingerprints.iter().map(|f| f.same_source_key);
            self.sources
                .entry((engine.to_string(), file.path.clone(), file.source.hash()))
                .or_default()
                .extend(keys.zip(mutants.iter().copied()));
            let known = Known {
                run,
                source: file.source,
                fingerprints: file.fingerprints,
                shapes: file.shapes,
                mutants,
            };
            files.insert(file.path.into(), Rc::new(known));
        }
        if self.continued_by[run] > 0 {
            self.states.insert(run, Rc::new(state));
        }
    }
}

/// The files of a report that can be used, with their fingerprints. The others are added to
/// `skipped`.
fn read_files(
    run_dir: &str,
    report: Report,
    known: &Files,
    skipped: &mut Vec<SkippedFile>,
) -> Vec<Current> {
    let mut paths = HashSet::new();
    let mut files = Vec::with_capacity(report.files.len());
    for (key, file) in report.files {
        let mut skip = |path: &str, reason: String| {
            skipped.push(SkippedFile {
                path: path.to_string(),
                mutants: file.mutants.len(),
                reason,
            });
        };
        let Some(path) = repo_path(run_dir, &key) else {
            skip(&key, "not a path inside the repository".to_string());
            continue;
        };
        if !paths.insert(path.clone()) {
            skip(
                &path,
                "another file of the report has the same path".to_string(),
            );
            continue;
        }
        let source = Source::new(&file.source);

        // Most files don't change from commit to commit. Those are not parsed again.
        let same = known.get(path.as_str()).filter(|known| {
            known.source.hash() == source.hash()
                && known.shapes.len() == file.mutants.len()
                && known
                    .shapes
                    .iter()
                    .zip(&file.mutants)
                    .all(|(shape, mutant)| shape.fits(mutant))
        });
        let (fingerprints, shapes) = match same {
            Some(known) => (known.fingerprints.clone(), known.shapes.clone()),
            None => match fingerprint_file(&path, &file) {
                Ok(fingerprints) => (
                    Rc::new(fingerprints),
                    Rc::new(file.mutants.iter().map(Shape::of).collect()),
                ),
                Err(error) => {
                    skipped.push(SkippedFile {
                        path,
                        mutants: file.mutants.len(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            },
        };
        files.push(Current {
            mutants: vec![None; file.mutants.len()],
            path,
            source: Rc::new(source),
            file,
            fingerprints,
            shapes,
        });
    }
    files
}

/// Gives the mutants of `current` that the base knows their numbers, and returns those.
fn find_in_base(
    current: &mut [Current],
    known: &Files,
    changes: Option<&Changes>,
) -> HashSet<usize> {
    let before: matching::Files = known
        .iter()
        .map(|(path, file)| {
            let mutants = Mutants {
                source: &file.source,
                fingerprints: &file.fingerprints,
            };
            (&**path, mutants)
        })
        .collect();
    let after: matching::Files = current
        .iter()
        .map(|file| {
            let mutants = Mutants {
                source: &file.source,
                fingerprints: &file.fingerprints,
            };
            (file.path.as_str(), mutants)
        })
        .collect();
    let mut matches = match_files(&before, &after, changes);
    let found: Vec<Vec<Option<usize>>> = current
        .iter()
        .map(|file| {
            let partners = matches.remove(file.path.as_str()).unwrap_or_default();
            partners
                .into_iter()
                .map(|partner| partner.map(|p| known[p.path].mutants[p.position]))
                .collect()
        })
        .collect();

    let mut taken = HashSet::new();
    for (file, found) in current.iter_mut().zip(found) {
        taken.extend(found.iter().flatten());
        file.mutants = found;
    }
    taken
}
