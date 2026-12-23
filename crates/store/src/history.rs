//! Goes through the runs and gives every result a mutant. No SQL.
//!
//! After each clean run, it keeps per engine and path the *versions* of the file: the mutants of
//! one source each, newest first. A run starts from the versions of its base. See the module
//! docs of the crate for the rules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use mutrends_archive::{Mode, RunMetadata};
use mutrends_ingest::fingerprint::{
    Fingerprint, Functions, MutantId, fingerprint_file, match_some_mutants,
};
use mutrends_ingest::git::Changes;
use mutrends_ingest::ingest::repo_path;
use mutrends_ingest::matching::{
    After, Before, Mutants, SourceHash, match_files, match_same_source,
};
use mutrends_ingest::report::{FileResult, Location, Mutant, MutantStatus, Report};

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
    pub location: Location,
}

/// A file of a report that is not in the history.
pub(crate) struct SkippedFile {
    pub path: String,
    pub mutants: usize,
    pub reason: String,
}

/// The mutants of one source of a file.
#[derive(Clone)]
struct Version {
    source: SourceHash,
    fingerprints: Rc<Vec<Fingerprint>>,
    /// The number of each mutant, in the order of `fingerprints`.
    mutants: Rc<Vec<usize>>,
    /// What the fingerprints were computed from, if the version holds just the mutants of one
    /// report, in its order.
    shapes: Option<Rc<Vec<Shape>>>,
}

/// The fields of a mutant that its fingerprint is computed from.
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

/// The versions of each file, by path. None is empty, and no mutant is in two.
type Files = BTreeMap<Rc<str>, Rc<Vec<Version>>>;

/// What a clean run leaves to the runs that continue it.
#[derive(Clone, Default)]
struct State {
    /// By engine.
    engines: BTreeMap<Rc<str>, Files>,
}

impl State {
    fn versions(&self, engine: &str, path: &str) -> &[Version] {
        self.engines
            .get(engine)
            .and_then(|files| files.get(path))
            .map_or(&[], |versions| versions.as_slice())
    }
}

/// A file of the run that is being added.
struct Current {
    path: String,
    source: SourceHash,
    file: FileResult,
    fingerprints: Rc<Vec<Fingerprint>>,
    shapes: Rc<Vec<Shape>>,
    /// The number of each mutant that has been found.
    mutants: Vec<Option<usize>>,
}

/// The history of the runs added so far.
pub(crate) struct History {
    mutants: usize,
    /// How many runs that are still to come continue each run.
    continued_by: Vec<usize>,
    /// The state after each run that a run to come continues.
    states: HashMap<usize, Rc<State>>,
    /// For each branch, the state after its last run and after its last run of another commit,
    /// each with its commit, the latest first.
    branches: HashMap<String, Vec<(String, Rc<State>)>>,
    /// The mutants of the clean runs by engine, path and source, each with its
    /// [`Fingerprint::same_source_key`].
    sources: HashMap<(String, String, SourceHash), HashMap<MutantId, usize>>,
}

impl History {
    /// A history of runs with these bases.
    pub(crate) fn new(bases: &[Option<usize>]) -> Self {
        let mut continued_by = vec![0; bases.len()];
        for base in bases.iter().flatten() {
            continued_by[*base] += 1;
        }
        Self {
            mutants: 0,
            continued_by,
            states: HashMap::new(),
            branches: HashMap::new(),
            sources: HashMap::new(),
        }
    }

    /// Adds the run at position `run`, which continues `base`. The base must have been added.
    /// `changes` are the files that differ between the two commits.
    pub(crate) fn add(
        &mut self,
        run: usize,
        base: Option<usize>,
        metadata: &RunMetadata,
        report: Report,
        changes: Option<&Changes>,
    ) -> Placed {
        let engine = metadata.engine.name.as_str();
        let inherited = base.map(|base| self.take_state(base)).unwrap_or_default();
        let no_files = Files::new();
        let known = inherited.engines.get(engine).unwrap_or(&no_files);

        let mut skipped = Vec::new();
        let mut current = read_files(&metadata.run_dir, report, known, &mut skipped);
        let mut taken = find_in_base(&mut current, known, changes);
        for file in &mut current {
            // What stays in the versions that the run carries along is still there.
            let carried: HashSet<usize> = match metadata.mode {
                Mode::Diff => inherited
                    .versions(engine, &file.path)
                    .iter()
                    .flat_map(|version| version.mutants.iter().copied())
                    .filter(|mutant| !taken.contains(mutant))
                    .collect(),
                Mode::Full | Mode::Incremental => HashSet::new(),
            };
            self.find_elsewhere(file, metadata, &carried, &mut taken);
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
                    location: mutant.location,
                });
            }
            files.push(PlacedFile {
                path: file.path.clone(),
                results,
            });
        }

        if !metadata.is_ephemeral() {
            self.remember(run, metadata, &inherited, current, &taken);
        }
        Placed {
            new_mutants,
            files,
            skipped,
        }
    }

    fn take_state(&mut self, base: usize) -> Rc<State> {
        self.continued_by[base] -= 1;
        let state = if self.continued_by[base] == 0 {
            self.states.remove(&base)
        } else {
            self.states.get(&base).cloned()
        };
        state.expect("a base is a clean run that was added before")
    }

    /// Looks for the mutants the base doesn't know in runs outside its history. That finds those
    /// of a pull request again after it was squashed or rebased.
    ///
    /// No mutant is found that is in `taken` or in `carried`.
    fn find_elsewhere(
        &self,
        file: &mut Current,
        metadata: &RunMetadata,
        carried: &HashSet<usize>,
        taken: &mut HashSet<usize>,
    ) {
        if file.mutants.iter().all(Option::is_some) {
            return;
        }
        let engine = &metadata.engine.name;
        let mut take = |mutant: &mut Option<usize>, found: usize| {
            let free = mutant.is_none() && !carried.contains(&found) && taken.insert(found);
            if free {
                *mutant = Some(found);
            }
            free
        };

        // Any clean run with the same source.
        let key = (engine.clone(), file.path.clone(), file.source);
        if let Some(known) = self.sources.get(&key) {
            for (mutant, fingerprint) in file.mutants.iter_mut().zip(file.fingerprints.iter()) {
                if let Some(&found) = known.get(&fingerprint.same_source_key) {
                    take(mutant, found);
                }
            }
        }

        // The last run of the branch for another commit.
        let state = metadata
            .branch
            .as_ref()
            .and_then(|branch| self.branches.get(branch))
            .and_then(|last| last.iter().find(|(commit, _)| *commit != metadata.commit));
        let Some((_, state)) = state else {
            return;
        };
        let versions = state.versions(engine, &file.path);
        let functions = Functions::of(
            versions.iter().flat_map(|v| v.fingerprints.iter()),
            file.fingerprints.iter(),
        );
        // A mutant found in one version is left out of the older ones, where it could win over the
        // mutant that belongs there. Those found before this loop stay in: they keep new mutants
        // from pairing with their old selves.
        let mut rest: Vec<usize> = (0..file.mutants.len()).collect();
        for version in versions {
            let fingerprints: Vec<Fingerprint> =
                rest.iter().map(|&i| file.fingerprints[i]).collect();
            let pairs = if version.source == file.source {
                match_same_source(&version.fingerprints, &fingerprints)
            } else {
                match_some_mutants(&version.fingerprints, &fingerprints, &functions)
            };
            let mut pairs = pairs.into_iter();
            rest.retain(|&i| {
                let pair = pairs.next().flatten();
                !pair.is_some_and(|position| take(&mut file.mutants[i], version.mutants[position]))
            });
        }
    }

    /// Keeps what later runs need of the clean run `run`. `taken` are its mutants.
    fn remember(
        &mut self,
        run: usize,
        metadata: &RunMetadata,
        inherited: &State,
        current: Vec<Current>,
        taken: &HashSet<usize>,
    ) {
        let engine = metadata.engine.name.as_str();
        let mut state = inherited.clone();
        let files = state.engines.entry(engine.into()).or_default();
        for file in current {
            let mutants: Vec<usize> = file.mutants.into_iter().flatten().collect();
            let keys = file.fingerprints.iter().map(|f| f.same_source_key);
            self.sources
                .entry((engine.to_string(), file.path.clone(), file.source))
                .or_default()
                .extend(keys.zip(mutants.iter().copied()));

            let path: Rc<str> = file.path.into();
            let report = Version {
                source: file.source,
                fingerprints: file.fingerprints,
                mutants: Rc::new(mutants),
                shapes: Some(file.shapes),
            };
            let mut versions = match metadata.mode {
                Mode::Diff => merge(files.get(&path).map_or(&[], |v| v), report, taken),
                // The report has all mutants of the file.
                Mode::Full | Mode::Incremental => vec![report],
            };
            versions.retain(|version| !version.mutants.is_empty());
            if versions.is_empty() {
                files.remove(&path);
            } else {
                files.insert(path, Rc::new(versions));
            }
        }

        let state = Rc::new(state);
        if let Some(branch) = &metadata.branch {
            let last = self.branches.entry(branch.clone()).or_default();
            last.retain(|(commit, _)| *commit != metadata.commit);
            last.insert(0, (metadata.commit.clone(), state.clone()));
            last.truncate(2);
        }
        if self.continued_by[run] > 0 {
            self.states.insert(run, state);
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
    for (key, mut file) in report.files {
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
        // Locations don't depend on the kind of line endings, but the offsets in fingerprints
        // do, and a version can hold those of several reports. Not with `\r\r\n`, which is two
        // line endings.
        if file.source.contains("\r\n") && !file.source.contains("\r\r") {
            file.source = file.source.replace("\r\n", "\n");
        }
        let source = SourceHash::of(&file.source);

        // Most files don't change from commit to commit. Those are not parsed again.
        let same = known
            .get(path.as_str())
            .and_then(|versions| versions.first())
            .filter(|version| version.source == source)
            .and_then(|version| Some((&version.fingerprints, version.shapes.as_ref()?)))
            .filter(|(_, shapes)| {
                shapes.len() == file.mutants.len()
                    && shapes.iter().zip(&file.mutants).all(|(s, m)| s.fits(m))
            });
        let (fingerprints, shapes) = match same {
            Some((fingerprints, shapes)) => (fingerprints.clone(), shapes.clone()),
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
            source,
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
    let before: Before = known
        .iter()
        .map(|(path, versions)| {
            let versions = versions
                .iter()
                .map(|version| Mutants {
                    source: version.source,
                    fingerprints: &version.fingerprints,
                })
                .collect();
            (&**path, versions)
        })
        .collect();
    let after: After = current
        .iter()
        .map(|file| {
            let mutants = Mutants {
                source: file.source,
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
                .map(|partner| partner.map(|p| known[p.path][p.version].mutants[p.position]))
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

/// The versions of a file after a partial run: that of its report, and what it did not test of
/// the `older` ones. `taken` are the mutants of the run.
fn merge(older: &[Version], mut report: Version, taken: &HashSet<usize>) -> Vec<Version> {
    let mut versions = Vec::with_capacity(older.len() + 1);
    for version in older {
        let left: Vec<usize> = (0..version.mutants.len())
            .filter(|&i| !taken.contains(&version.mutants[i]))
            .collect();
        if version.source == report.source {
            if !left.is_empty() {
                let fingerprints = Rc::make_mut(&mut report.fingerprints);
                fingerprints.extend(left.iter().map(|&i| version.fingerprints[i]));
                let mutants = Rc::make_mut(&mut report.mutants);
                mutants.extend(left.iter().map(|&i| version.mutants[i]));
                report.shapes = None;
            }
        } else if left.len() == version.mutants.len() {
            versions.push(version.clone());
        } else {
            versions.push(Version {
                source: version.source,
                fingerprints: Rc::new(left.iter().map(|&i| version.fingerprints[i]).collect()),
                mutants: Rc::new(left.iter().map(|&i| version.mutants[i]).collect()),
                shapes: None,
            });
        }
    }
    versions.insert(0, report);
    versions
}
