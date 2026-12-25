//! Append-only storage of raw reports and their run metadata.
//!
//! The archive is the source of truth. Everything else can be rebuilt from it, without the
//! repository the runs were made in.
//!
//! # Layout
//!
//! An archive is one directory, by default `.mutrends/archive/` at the top of the work tree,
//! with one file per run: `<id>.run.gz`. The id starts with the time the run was recorded, so
//! sorting the ids sorts the runs by that time, and ends with a hash of the file's content.
//!
//! A run file is gzipped and holds:
//!
//! 1. one line of JSON, the [`RunMetadata`] plus `"format": 1` ([`FORMAT`]),
//! 2. after that line's `\n`, the engine's report, byte for byte as it was handed in.
//!
//! So `zcat <file> | head -n 1` shows the metadata and `zcat <file> | tail -n +2` gives back the
//! report.
//!
//! # What is guaranteed
//!
//! - **Append-only:** there is no way to change or delete a run, and [`Archive::append`] never
//!   replaces a file. Appending the same metadata and report again is
//!   [`ArchiveError::AlreadyArchived`].
//! - **All or nothing:** a run is written to a temporary file (`.tmp-*`, ignored by readers) and
//!   only then given its name, so an interrupted append leaves no half-written run. An append
//!   that fails, other than with [`ArchiveError::AlreadyArchived`], has not stored the run.
//! - A damaged or cut-off file is an error when it is read, never a shorter report: gzip
//!   carries the length and checksum of its content.
//! - Since names depend only on content, two archives are merged by copying the files of one
//!   into the other.
//!
//! # Changing the format
//!
//! Old runs must stay readable forever. A new field must be optional, and readers ignore fields
//! they don't know. Any other change raises [`FORMAT`], and the reader keeps reading the old
//! formats.
//!
//! # Known limitations
//!
//! - The same report recorded at two different times is two runs: the archive doesn't know
//!   whether the engine ran twice.
//! - Where a directory can't be synced (on Windows and some network file systems), a power failure
//!   right after an append can lose the new run. This is not reported.
//! - The content isn't checked: whether the report parses is up to whoever appends it.

use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The version of the run file format this crate writes.
pub const FORMAT: u32 = 1;

const EXTENSION: &str = ".run.gz";

/// Everything about a run that its report doesn't reliably say.
///
/// All paths are relative to the top of the work tree and use `/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunMetadata {
    /// When the run was added to the history, in milliseconds since the Unix epoch.
    pub recorded_at_ms: u64,
    /// `HEAD`'s commit id, in lowercase hex.
    pub commit: String,
    /// The commit's parents, in order.
    pub parents: Vec<String>,
    /// The short name of the branch, if known.
    pub branch: Option<String>,
    /// Whether what ran was not what the commit has: tracked files differed from it, or the
    /// report has files git doesn't track. See [`RunMetadata::is_ephemeral`].
    pub dirty: bool,
    pub engine: Engine,
    pub mode: Mode,
    pub origin: Origin,
    /// When the engine started, in milliseconds since the Unix epoch, if known.
    pub started_at_ms: Option<u64>,
    /// How long the engine ran, if known.
    pub duration_ms: Option<u64>,
    /// The directory the engine ran in, empty for the top of the work tree. The report's paths
    /// are relative to it.
    pub run_dir: String,
    /// The part of the report's files that differs from the base of the diff the run was limited
    /// to. `None` means unknown, which is not the same as an empty list: then none of them differs.
    /// The run can still have fresh results, since an engine may also test mutants again whose
    /// tests changed.
    pub scope: Option<Vec<ScopedFile>>,
}

impl RunMetadata {
    /// Whether the run belongs to no commit, because the work tree was dirty. Such a run is for
    /// the local view only and must never reach a shared history.
    pub fn is_ephemeral(&self) -> bool {
        self.dirty
    }
}

/// The engine that ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    pub name: String,
    pub version: Option<String>,
}

/// How much of the code the engine was asked to mutate.
///
/// Another variant needs a new [`FORMAT`]: older readers take a name they don't know for damage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// All of it.
    Full,
    /// Only the code a diff changed.
    Diff,
    /// All of it, but results may be carried over from an earlier run.
    Incremental,
}

/// Where a run was made.
///
/// Another variant needs a new [`FORMAT`]: older readers take a name they don't know for damage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Ci,
    Local,
}

/// A file of the report that differs from the base of the diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedFile {
    pub path: String,
    /// The new and changed lines. `None` means the whole file. The list is empty if the file only
    /// lost lines.
    pub lines: Option<Vec<LineRange>>,
}

/// Lines, starting at 1. Both ends are included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

/// The name of a run in the archive. Ids sort by the time the run was recorded.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId(String);

impl RunId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RunId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A run as it was archived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub metadata: RunMetadata,
    /// The engine's report, unchanged.
    pub report: Vec<u8>,
}

/// `path` as an error message shows it: without the `\\?\` that canonical paths have on Windows.
/// Users don't type it, and many programs don't accept it.
pub fn shown(path: &Path) -> String {
    let path = path.display().to_string();
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path;
    };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        format!(r"\\{share}")
    } else if rest.as_bytes().get(1) == Some(&b':') {
        rest.to_string()
    } else {
        // Others, such as `\\?\Volume{…}\`, have no shorter form.
        path
    }
}

/// The text of `error`, with `path` and the paths below it as [`shown`] shows them. For errors of
/// libraries that name the file themselves.
pub fn shown_in(error: &(impl Display + ?Sized), path: &Path) -> String {
    let quoted = |path: &str| format!("{path:?}").trim_matches('"').to_string();
    let (from, to) = (path.display().to_string(), shown(path));
    error
        .to_string()
        .replace(&from, &to)
        .replace(&quoted(&from), &quoted(&to))
}

/// Why the archive could not be written or read.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error("{}: {source}", shown(path))]
    Io { path: PathBuf, source: io::Error },
    #[error("run {0} is already in the archive")]
    AlreadyArchived(RunId),
    #[error(
        "{} has archive format {format}, newer than {FORMAT}: update mutrends",
        shown(path)
    )]
    UnsupportedFormat { path: PathBuf, format: u32 },
    #[error("{} is not a valid run file: {reason}", shown(path))]
    Corrupt { path: PathBuf, reason: String },
}

/// A local directory of runs.
#[derive(Debug, Clone)]
pub struct Archive {
    dir: PathBuf,
    /// A directory to keep out of git, see [`Archive::in_work_tree`].
    ignored: Option<PathBuf>,
}

impl Archive {
    /// The archive in `dir`. Nothing is created before the first [`Archive::append`].
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            ignored: None,
        }
    }

    /// The default archive of the work tree with the top directory `root`:
    /// `.mutrends/archive/`.
    ///
    /// The first append also calls [`Archive::keep_out_of_git`].
    pub fn in_work_tree(root: &Path) -> Self {
        let mutrends = root.join(".mutrends");
        Self {
            dir: mutrends.join("archive"),
            ignored: Some(mutrends),
        }
    }

    /// The directory that holds the run files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Adds a run.
    pub fn append(&self, metadata: &RunMetadata, report: &[u8]) -> Result<RunId, ArchiveError> {
        let header = header_line(metadata);
        let hash = Sha256::new()
            .chain_update(&header)
            .chain_update(report)
            .finalize();
        let hash: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
        let id = RunId(format!("{:013}-{hash}", metadata.recorded_at_ms));

        self.create_dir()?;
        let path = self.path(&id);
        let io = |source| ArchiveError::Io {
            path: path.clone(),
            source,
        };
        // Opened up front: once the run has its name, nothing may fail any more. Only Unix can
        // open a directory.
        #[cfg(unix)]
        let dir = File::open(&self.dir).map_err(|source| ArchiveError::Io {
            path: self.dir.clone(),
            source,
        })?;
        let mut file = temp_file(&self.dir).map_err(io)?;
        let mut gzip = GzEncoder::new(file.as_file_mut(), Compression::default());
        gzip.write_all(&header).map_err(io)?;
        gzip.write_all(report).map_err(io)?;
        gzip.finish().map_err(io)?;
        file.as_file().sync_all().map_err(io)?;
        file.persist_noclobber(&path).map_err(|e| {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                ArchiveError::AlreadyArchived(id.clone())
            } else {
                io(e.error)
            }
        })?;
        // Makes the new name survive a power failure. The run is stored even if this fails, and an
        // error would invite the caller to store it again.
        #[cfg(unix)]
        let _ = dir.sync_all();
        Ok(id)
    }

    /// The ids of all runs, oldest first. An archive that doesn't exist yet has none.
    pub fn runs(&self) -> Result<Vec<RunId>, ArchiveError> {
        let io = |source| ArchiveError::Io {
            path: self.dir.clone(),
            source,
        };
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io(e)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry.map_err(io)?.file_name();
            let id = name.to_str().and_then(|name| name.strip_suffix(EXTENSION));
            if let Some(id) = id.filter(|id| !id.starts_with('.')) {
                ids.push(RunId(id.to_string()));
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Reads a run.
    pub fn read(&self, id: &RunId) -> Result<Run, ArchiveError> {
        let path = self.path(id);
        let compressed = read_file(&path)?;
        let mut content = Vec::new();
        GzDecoder::new(compressed.as_slice())
            .read_to_end(&mut content)
            .map_err(|e| corrupt(&path, e))?;
        let end = content
            .iter()
            .position(|&byte| byte == b'\n')
            .ok_or_else(|| corrupt(&path, "no metadata line"))?;
        let report = content.split_off(end + 1);
        let metadata = parse_header(&path, &content)?;
        Ok(Run { metadata, report })
    }

    /// Reads the metadata of a run, without unpacking its report. So unlike [`Archive::read`],
    /// it doesn't notice damage after the metadata.
    pub fn metadata(&self, id: &RunId) -> Result<RunMetadata, ArchiveError> {
        let path = self.path(id);
        let line = unpack_header(&path, &read_file(&path)?)?;
        parse_header(&path, &line)
    }

    /// The runs that have exactly this report, oldest first.
    ///
    /// The metadata of every run is read, so a run whose metadata is damaged is an error. Other
    /// reports are only unpacked if they have the same length.
    pub fn with_report(&self, report: &[u8]) -> Result<Vec<(RunId, RunMetadata)>, ArchiveError> {
        let mut found = Vec::new();
        for id in self.runs()? {
            let path = self.path(&id);
            let compressed = read_file(&path)?;
            let line = unpack_header(&path, &compressed)?;
            let metadata = parse_header(&path, &line)?;
            // A gzip file ends with the length of its content, modulo 2^32.
            let length = ((line.len() + report.len()) as u32).to_le_bytes();
            if compressed.ends_with(&length) && self.read(&id)?.report == report {
                found.push((id, metadata));
            }
        }
        Ok(found)
    }

    /// The file that holds the run `id`.
    pub fn path(&self, id: &RunId) -> PathBuf {
        self.dir.join(format!("{id}{EXTENSION}"))
    }

    fn create_dir(&self) -> Result<(), ArchiveError> {
        let missing: Vec<&Path> = self
            .dir
            .ancestors()
            .take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists())
            .collect();
        fs::create_dir_all(&self.dir).map_err(|source| ArchiveError::Io {
            path: self.dir.clone(),
            source,
        })?;
        // Syncing a directory doesn't sync its own name, which is in its parent.
        for parent in missing.iter().filter_map(|dir| dir.parent()) {
            sync_dir(if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            });
        }
        self.keep_out_of_git()
    }

    /// Writes a `.mutrends/.gitignore` that ignores everything in `.mutrends/`, unless there is
    /// one already. That directory must exist. Does nothing for an archive that was opened with
    /// [`Archive::new`].
    ///
    /// Call it before writing another file to `.mutrends/`: an archive that was copied from
    /// another work tree can have runs, but no `.gitignore`.
    pub fn keep_out_of_git(&self) -> Result<(), ArchiveError> {
        let Some(ignored) = &self.ignored else {
            return Ok(());
        };
        let path = ignored.join(".gitignore");
        if path.exists() {
            return Ok(());
        }
        // Complete or not there at all: a file that is there is never written again.
        let write = || {
            let mut file = temp_file(ignored)?;
            // Not through `file`, which adds its path to errors.
            file.as_file_mut().write_all(b"*\n")?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(&path) {
                Err(e) if e.error.kind() != io::ErrorKind::AlreadyExists => Err(e.error),
                _ => Ok(()),
            }
        };
        write().map_err(|source| ArchiveError::Io {
            path: path.clone(),
            source,
        })
    }
}

/// A run file as it is on disk. Read before decoding, to tell a file that can't be read from
/// one that is damaged.
fn read_file(path: &Path) -> Result<Vec<u8>, ArchiveError> {
    fs::read(path).map_err(|source| ArchiveError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn corrupt(path: &Path, reason: impl ToString) -> ArchiveError {
    ArchiveError::Corrupt {
        path: path.to_path_buf(),
        reason: reason.to_string(),
    }
}

/// The first line of the run file at `path`, with its `\n`. The rest isn't unpacked.
fn unpack_header(path: &Path, compressed: &[u8]) -> Result<Vec<u8>, ArchiveError> {
    let mut line = Vec::new();
    BufReader::new(GzDecoder::new(compressed))
        .read_until(b'\n', &mut line)
        .map_err(|e| corrupt(path, e))?;
    if !line.ends_with(b"\n") {
        return Err(corrupt(path, "no metadata line"));
    }
    Ok(line)
}

/// The metadata in the first line of the run file at `path`.
fn parse_header(path: &Path, line: &[u8]) -> Result<RunMetadata, ArchiveError> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }

    // The format first: a newer one should be reported as such, not as a broken field.
    let Format { format } = serde_json::from_slice(line).map_err(|e| corrupt(path, e))?;
    if format > FORMAT {
        return Err(ArchiveError::UnsupportedFormat {
            path: path.to_path_buf(),
            format,
        });
    }
    serde_json::from_slice(line).map_err(|e| corrupt(path, e))
}

/// A temporary file in `dir`, where it will get its final name: that way, naming it doesn't copy
/// it. Removed on drop.
fn temp_file(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    // Opened here, so that it gets the permissions of any new file and that errors are those of the
    // system. `tempfile_in` makes it private, and adds its path to the errors.
    tempfile::Builder::new()
        .prefix(".tmp-")
        .make_in(dir, |path| {
            File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
        })
}

/// Makes new names in `dir` survive a power failure, where a directory can be synced.
fn sync_dir(dir: &Path) {
    // Only Unix can open a directory.
    if cfg!(unix) {
        let _ = File::open(dir).and_then(|dir| dir.sync_all());
    }
}

/// The first line of a run file, with its `\n`.
fn header_line(metadata: &RunMetadata) -> Vec<u8> {
    #[derive(Serialize)]
    struct Header<'a> {
        format: u32,
        #[serde(flatten)]
        metadata: &'a RunMetadata,
    }

    let header = Header {
        format: FORMAT,
        metadata,
    };
    // Compact JSON has no line breaks: those in strings are escaped.
    let mut line = serde_json::to_vec(&header).expect("metadata is always valid JSON");
    line.push(b'\n');
    line
}
