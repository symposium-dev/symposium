//! Keeping what a trial left under `results/` (RFD reference, "Retained results").
//!
//! Every source is reached from the runner-owned evaluation root, and every component
//! is inspected without following links before each read. Recursive walks apply the
//! same rule to every entry. Retention also requires a quiescent trial: after process
//! supervision becomes uncertain, path-based evidence is not read.
//!
//! This closes symlink and Windows reparse-point traversal. Hard links and mount points
//! are excluded by the sandbox, which gives submissions neither a host source for a
//! hard link nor mount capability. Publication is atomic: a failed retention leaves no
//! destination behind.

#[cfg(test)]
mod tests;

use std::fs::{self, File};
use std::io::{self, Read, Seek as _, SeekFrom, Write as _};
use std::path::{Component, Path, PathBuf};

use tempfile::TempDir;
use thiserror::Error;

use super::{Done, RESULT_FILE};
use crate::observe::file;
use crate::observe::sync::{MAX_CACHE_ENTRIES, MAX_RECORD_BYTES, RETAINED_ROOT};
use crate::run::Configuration;
use crate::tree::{EntryKind, TreeEntry, WalkError};

pub(crate) const SKIPPED_FILE: &str = "retention-skipped.txt";

const MAX_HOOK_LOG_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub(crate) enum RetainError {
    #[error("`{}` already exists", .0.display())]
    Exists(PathBuf),
    #[error("the trial is not quiescent, so its paths cannot be retained safely")]
    NotQuiescent,
    #[error("`{}` is outside the runner-owned evaluation root", .0.display())]
    OutsideAnchor(PathBuf),
    #[error("`{}` contains a path component retention does not accept", .0.display())]
    UnsafePath(PathBuf),
    #[error("`{}` is missing, linked, or not a regular file", .0.display())]
    Required(PathBuf),
    #[error("cannot inspect `{}`", .path.display())]
    Inspect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot create `{}`", .path.display())]
    Create {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot keep `{}`", .path.display())]
    Copy {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

struct Sources<'a> {
    anchor: &'a Path,
    root: &'a Path,
    root_from_anchor: PathBuf,
}

#[derive(Debug)]
enum Found {
    Missing,
    Entry(EntryKind),
    Blocked { at: PathBuf, kind: EntryKind },
}

enum CopyFailure {
    Source(io::Error),
    Destination(io::Error),
}

struct Keeper<'a> {
    sources: Sources<'a>,
    staging: TempDir,
    skipped: Vec<String>,
}

impl Done {
    /// Copies this trial's retained evidence into a new `destination`.
    ///
    /// # Errors
    ///
    /// When containment is uncertain, the trial is outside its anchor, a required
    /// artifact is missing or unsafe, inspection fails, or output cannot be written.
    pub(crate) fn retain(&self, destination: &Path) -> Result<(), RetainError> {
        if !self.quiescent {
            return Err(RetainError::NotQuiescent);
        }
        let sources = Sources::new(&self.anchor, &self.root)?;
        sources.require_dir(Path::new(""))?;
        let mut keeper = Keeper::new(sources, destination)?;
        self.keep(&mut keeper)?;
        keeper.publish(destination)
    }

    fn keep(&self, keeper: &mut Keeper<'_>) -> Result<(), RetainError> {
        keeper.required(Path::new(RESULT_FILE), RESULT_FILE)?;
        keeper.file(Path::new("srt.json"), "srt.json")?;
        keeper.tree(Path::new("project"), "submission", |path| {
            !path.starts_with("target")
        })?;
        keeper.tree(Path::new("grading/logs"), "grading", |_| true)?;
        if let Some(session) = &self.session {
            keeper.required(&self.relative(&session.transcript)?, "transcript.jsonl")?;
            keeper.required(&self.relative(&session.stderr)?, "stderr.log")?;
            if let Some(response) = &session.response {
                keeper.write("response.txt", response.as_bytes())?;
            }
        }
        if self.configuration == Configuration::Symposium {
            keeper.file_bounded(
                Path::new("evidence/hook-trace.jsonl"),
                "hook-trace.jsonl",
                MAX_HOOK_LOG_BYTES,
            )?;
            keeper.tree(Path::new("evidence"), "evidence", |path| {
                !path.starts_with("hook-trace.jsonl") && !path.starts_with("hook-records.jsonl")
            })?;
            keeper.file_bounded(
                Path::new("evidence/hook-records.jsonl"),
                "evidence/hook-records.jsonl",
                MAX_HOOK_LOG_BYTES,
            )?;
            keeper.joined_logs(Path::new("home/.symposium/logs"), "symposium.log")?;
            if self.session.is_some() {
                keeper.sync_records(Path::new("home/.symposium/cache/workspaces"))?;
            }
        }
        Ok(())
    }

    fn relative(&self, path: &Path) -> Result<PathBuf, RetainError> {
        path.strip_prefix(&self.root)
            .map(Path::to_owned)
            .map_err(|_| RetainError::OutsideAnchor(path.to_owned()))
    }
}

impl<'a> Sources<'a> {
    fn new(anchor: &'a Path, root: &'a Path) -> Result<Self, RetainError> {
        if !anchor.is_absolute() || !root.is_absolute() {
            return Err(RetainError::OutsideAnchor(root.to_owned()));
        }
        let root_from_anchor = root
            .strip_prefix(anchor)
            .map_err(|_| RetainError::OutsideAnchor(root.to_owned()))?
            .to_owned();
        validate_relative(&root_from_anchor)?;
        if root_from_anchor.as_os_str().is_empty() {
            return Err(RetainError::OutsideAnchor(root.to_owned()));
        }
        Ok(Self {
            anchor,
            root,
            root_from_anchor,
        })
    }

    fn inspect(&self, relative: &Path) -> Result<Found, RetainError> {
        validate_relative(relative)?;
        let target = self.root.join(relative);
        let mut current = self.anchor.to_owned();
        match inspect_one(&current)? {
            Found::Entry(EntryKind::Dir) => {}
            Found::Entry(kind) => return Ok(Found::Blocked { at: current, kind }),
            other => return Ok(other),
        }
        for component in self
            .root_from_anchor
            .components()
            .chain(relative.components())
        {
            let Component::Normal(name) = component else {
                unreachable!("relative paths were validated")
            };
            current.push(name);
            match inspect_one(&current)? {
                Found::Entry(kind) if current == target => return Ok(Found::Entry(kind)),
                Found::Entry(EntryKind::Dir) => {}
                Found::Entry(kind) => return Ok(Found::Blocked { at: current, kind }),
                other => return Ok(other),
            }
        }
        Ok(Found::Entry(EntryKind::Dir))
    }

    fn require_dir(&self, relative: &Path) -> Result<(), RetainError> {
        match self.inspect(relative)? {
            Found::Entry(EntryKind::Dir) => Ok(()),
            _ => Err(RetainError::Required(self.path(relative))),
        }
    }

    fn path(&self, relative: &Path) -> PathBuf {
        self.root.join(relative)
    }
}

impl<'a> Keeper<'a> {
    fn new(sources: Sources<'a>, destination: &Path) -> Result<Self, RetainError> {
        match inspect_one(destination)? {
            Found::Missing => {}
            Found::Entry(_) | Found::Blocked { .. } => {
                return Err(RetainError::Exists(destination.to_owned()));
            }
        }
        let parent = destination.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(|source| create(parent, source))?;
        let staging = tempfile::Builder::new()
            .prefix(".retaining-")
            .tempdir_in(parent)
            .map_err(|source| create(parent, source))?;
        Ok(Self {
            sources,
            staging,
            skipped: Vec::new(),
        })
    }

    fn staging_dir(&self) -> &Path {
        self.staging.path()
    }

    fn required(&self, source: &Path, name: &str) -> Result<(), RetainError> {
        match self.sources.inspect(source)? {
            Found::Entry(EntryKind::File) => self.copy_required(source, name),
            _ => Err(RetainError::Required(self.sources.path(source))),
        }
    }

    fn inspect(&mut self, source: &Path, name: &str) -> Option<EntryKind> {
        match self.sources.inspect(source) {
            Ok(Found::Missing) => None,
            Ok(Found::Entry(kind)) => Some(kind),
            Ok(Found::Blocked { at, kind }) => {
                self.skip(name, &format!("{kind} in parent `{}`", at.display()));
                None
            }
            Err(error) => {
                self.skip(name, &format!("cannot inspect: {error}"));
                None
            }
        }
    }

    fn file(&mut self, source: &Path, name: &str) -> Result<(), RetainError> {
        match self.inspect(source, name) {
            None => Ok(()),
            Some(EntryKind::File) => self.copy_optional(source, name),
            Some(other) => {
                self.skip(name, &other.to_string());
                Ok(())
            }
        }
    }

    /// Copies an optional agent-written file only when all its bytes fit within the
    /// observation layer's bound.
    fn file_bounded(&mut self, source: &Path, name: &str, limit: u64) -> Result<(), RetainError> {
        match self.inspect(source, name) {
            None => return Ok(()),
            Some(EntryKind::File) => {}
            Some(other) => {
                self.skip(name, &other.to_string());
                return Ok(());
            }
        }
        let from = self.sources.path(source);
        let input = match file::open(&from, limit) {
            Ok(Some(input)) => input,
            Ok(None) => {
                self.skip(name, "changed before reading");
                return Ok(());
            }
            Err(error) => {
                self.skip(
                    name,
                    &format!("cannot read within the evidence bound: {error}"),
                );
                return Ok(());
            }
        };
        let to = self.copy_destination(name)?;
        let mut input = input.take(limit + 1);
        let mut output = File::create_new(&to).map_err(|source| RetainError::Copy {
            path: to.clone(),
            source,
        })?;
        match copy_contents(&mut input, &mut output) {
            Ok(copied) if copied <= limit => output
                .flush()
                .map_err(|source| RetainError::Copy { path: to, source }),
            Ok(_) => {
                drop(output);
                remove_partial(&to)?;
                self.skip(name, "grew beyond the evidence bound while being retained");
                Ok(())
            }
            Err(CopyFailure::Source(source)) => {
                drop(output);
                remove_partial(&to)?;
                self.skip(name, &format!("cannot read: {source}"));
                Ok(())
            }
            Err(CopyFailure::Destination(source)) => Err(RetainError::Copy { path: to, source }),
        }
    }

    fn tree(
        &mut self,
        source: &Path,
        name: &str,
        keep: impl Fn(&Path) -> bool,
    ) -> Result<(), RetainError> {
        let Some(entries) = self.listing(source, name, keep) else {
            return Ok(());
        };
        let destination = self.staging_dir().join(name);
        fs::create_dir(&destination).map_err(|source| create(&destination, source))?;
        for entry in entries {
            let to = destination.join(&entry.path);
            match entry.kind {
                EntryKind::Dir => fs::create_dir(&to).map_err(|source| create(&to, source))?,
                EntryKind::File => self
                    .copy_optional(&source.join(&entry.path), &format!("{name}/{}", entry.path))?,
                EntryKind::Symlink | EntryKind::Other => {
                    self.skip(&format!("{name}/{}", entry.path), &entry.kind.to_string());
                }
            }
        }
        Ok(())
    }

    fn joined_logs(&mut self, source: &Path, name: &str) -> Result<(), RetainError> {
        let Some(entries) = self.listing(source, name, |_| true) else {
            return Ok(());
        };
        let joined = self.staging_dir().join(name);
        let mut out = File::create_new(&joined).map_err(|source| create(&joined, source))?;
        for entry in entries {
            if entry.kind != EntryKind::File || entry.path.contains('/') {
                self.skip(&format!("{name}: {}", entry.path), &entry.kind.to_string());
                continue;
            }
            let relative = source.join(&entry.path);
            let shown = format!("{name}: {}", entry.path);
            if self.inspect(&relative, &shown) != Some(EntryKind::File) {
                continue;
            }
            let path = self.sources.path(&relative);
            let checkpoint = out.stream_position().map_err(|source| RetainError::Copy {
                path: joined.clone(),
                source,
            })?;
            match append_log(&mut out, &entry.path, &path) {
                Ok(()) => {}
                Err(CopyFailure::Source(source)) => {
                    out.set_len(checkpoint)
                        .and_then(|()| out.seek(SeekFrom::Start(checkpoint)).map(drop))
                        .map_err(|source| RetainError::Copy {
                            path: joined.clone(),
                            source,
                        })?;
                    self.skip(&shown, &format!("cannot read: {source}"));
                }
                Err(CopyFailure::Destination(source)) => {
                    return Err(RetainError::Copy {
                        path: joined.clone(),
                        source,
                    });
                }
            }
        }
        out.flush().map_err(|source| RetainError::Copy {
            path: joined,
            source,
        })
    }

    /// Keeps only the bounded cache surface the sync observer reads.
    ///
    /// The destination root is created even for a missing or unreadable cache so a
    /// complete-scan or root-gap source in `result.json` has a stable namespace. An
    /// over-limit cache retains no arbitrary prefix: enumeration order must not decide
    /// which agent-controlled records become evidence.
    fn sync_records(&mut self, source: &Path) -> Result<(), RetainError> {
        let destination = self.staging_dir().join(RETAINED_ROOT);
        fs::create_dir(&destination).map_err(|source| create(&destination, source))?;

        match self.inspect(source, RETAINED_ROOT) {
            None => return Ok(()),
            Some(EntryKind::Dir) => {}
            Some(other) => {
                self.skip(RETAINED_ROOT, &other.to_string());
                return Ok(());
            }
        }

        let directory = self.sources.path(source);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => {
                self.skip(RETAINED_ROOT, &format!("cannot list: {error}"));
                return Ok(());
            }
        };
        let mut seen = 0;
        let mut captured = Vec::with_capacity(MAX_CACHE_ENTRIES);
        for entry in entries {
            seen += 1;
            if seen > MAX_CACHE_ENTRIES {
                self.skip(
                    RETAINED_ROOT,
                    &format!("more than {MAX_CACHE_ENTRIES} cache entries"),
                );
                return Ok(());
            }
            match entry {
                Ok(entry) => captured.push(entry.file_name()),
                Err(error) => {
                    self.skip(RETAINED_ROOT, &format!("cannot read an entry: {error}"));
                }
            }
        }

        let mut names = Vec::with_capacity(captured.len());
        for name in captured {
            match name.into_string() {
                Ok(name) => names.push(name),
                Err(_) => self.skip(RETAINED_ROOT, "entry name is not UTF-8"),
            }
        }
        names.sort();

        for name in names {
            let entry = source.join(&name);
            let shown = format!("{RETAINED_ROOT}/{name}");
            match self.inspect(&entry, &shown) {
                Some(EntryKind::Dir) => {}
                None | Some(EntryKind::File | EntryKind::Other) => continue,
                Some(EntryKind::Symlink) => {
                    self.skip(&shown, "symlink");
                    continue;
                }
            }
            let state = entry.join("state.json");
            let shown = format!("{shown}/state.json");
            match self.inspect(&state, &shown) {
                Some(EntryKind::File) => {}
                None => continue,
                Some(other) => {
                    self.skip(&shown, &other.to_string());
                    continue;
                }
            }
            let bytes = match file::read(&self.sources.path(&state), MAX_RECORD_BYTES) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => continue,
                Err(error) => {
                    self.skip(&shown, &format!("cannot read: {error}"));
                    continue;
                }
            };
            let path = self.copy_destination(&shown)?;
            fs::write(&path, bytes).map_err(|source| RetainError::Copy { path, source })?;
        }
        Ok(())
    }

    fn listing(
        &mut self,
        source: &Path,
        name: &str,
        keep: impl Fn(&Path) -> bool,
    ) -> Option<Vec<TreeEntry>> {
        match self.inspect(source, name)? {
            EntryKind::Dir => {}
            other => {
                self.skip(name, &other.to_string());
                return None;
            }
        }
        walk(&self.sources, source, keep)
            .inspect_err(|error| self.skip(name, &error.to_string()))
            .ok()
    }

    fn copy_required(&self, source: &Path, name: &str) -> Result<(), RetainError> {
        if !matches!(self.sources.inspect(source)?, Found::Entry(EntryKind::File)) {
            return Err(RetainError::Required(self.sources.path(source)));
        }
        let from = self.sources.path(source);
        let to = self.copy_destination(name)?;
        copy_file(&from, &to).map_err(|failure| match failure {
            CopyFailure::Source(source) => RetainError::Copy { path: from, source },
            CopyFailure::Destination(source) => RetainError::Copy { path: to, source },
        })
    }

    fn copy_optional(&mut self, source: &Path, name: &str) -> Result<(), RetainError> {
        match self.sources.inspect(source) {
            Ok(Found::Entry(EntryKind::File)) => {}
            Ok(_) => {
                self.skip(name, "changed before reading");
                return Ok(());
            }
            Err(error) => {
                self.skip(name, &format!("cannot inspect: {error}"));
                return Ok(());
            }
        }

        let from = self.sources.path(source);
        let to = self.copy_destination(name)?;
        match copy_file(&from, &to) {
            Ok(()) => Ok(()),
            Err(CopyFailure::Source(source)) => {
                remove_partial(&to)?;
                self.skip(name, &format!("cannot read: {source}"));
                Ok(())
            }
            Err(CopyFailure::Destination(source)) => Err(RetainError::Copy { path: to, source }),
        }
    }

    fn copy_destination(&self, name: &str) -> Result<PathBuf, RetainError> {
        let to = self.staging_dir().join(name);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|source| create(parent, source))?;
        }
        Ok(to)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), RetainError> {
        let path = self.staging_dir().join(name);
        fs::write(&path, bytes).map_err(|source| RetainError::Copy { path, source })
    }

    fn skip(&mut self, what: &str, why: &str) {
        self.skipped.push(format!("{what}: {why}\n"));
    }

    fn publish(self, destination: &Path) -> Result<(), RetainError> {
        if !self.skipped.is_empty() {
            self.write(SKIPPED_FILE, self.skipped.concat().as_bytes())?;
        }
        fs::rename(self.staging_dir(), destination)
            .map_err(|source| create(destination, source))?;
        let _ = self.staging.keep();
        Ok(())
    }
}

fn walk(
    sources: &Sources<'_>,
    root: &Path,
    keep: impl Fn(&Path) -> bool,
) -> Result<Vec<TreeEntry>, WalkError> {
    let mut entries = Vec::new();
    walk_into(sources, root, Path::new(""), &keep, &mut entries)?;
    Ok(entries)
}

fn walk_into<F>(
    sources: &Sources<'_>,
    root: &Path,
    prefix: &Path,
    keep: &F,
    entries: &mut Vec<TreeEntry>,
) -> Result<(), WalkError>
where
    F: Fn(&Path) -> bool,
{
    let relative = root.join(prefix);
    let shown = show(prefix);
    sources
        .require_dir(&relative)
        .map_err(|error| WalkError::Inspect {
            path: shown.clone(),
            source: io::Error::other(error),
        })?;
    let mut children = Vec::new();
    for child in fs::read_dir(sources.path(&relative)).map_err(|source| WalkError::Read {
        path: shown.clone(),
        source,
    })? {
        let child = child.map_err(|source| WalkError::Read {
            path: shown.clone(),
            source,
        })?;
        children.push(child.file_name());
    }
    children.sort();

    for name in children {
        let name = name.into_string().map_err(|name| WalkError::NonUtf8 {
            path: show(&prefix.join(name.to_string_lossy().as_ref())),
        })?;
        let child = prefix.join(name);
        if !keep(&child) {
            continue;
        }
        let child_relative = root.join(&child);
        let child_shown = show(&child);
        let kind = match sources
            .inspect(&child_relative)
            .map_err(|error| WalkError::Inspect {
                path: child_shown.clone(),
                source: io::Error::other(error),
            })? {
            Found::Entry(kind) | Found::Blocked { kind, .. } => kind,
            Found::Missing => {
                return Err(WalkError::Inspect {
                    path: child_shown,
                    source: io::ErrorKind::NotFound.into(),
                });
            }
        };
        entries.push(TreeEntry {
            path: child_shown,
            kind,
        });
        if kind == EntryKind::Dir {
            walk_into(sources, root, &child, keep, entries)?;
        }
    }
    Ok(())
}

fn show(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        path.components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }
}

fn validate_relative(path: &Path) -> Result<(), RetainError> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        Ok(())
    } else {
        Err(RetainError::UnsafePath(path.to_owned()))
    }
}

fn inspect_one(path: &Path) -> Result<Found, RetainError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Found::Entry(EntryKind::of_metadata(&metadata))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Found::Missing),
        Err(source) => Err(RetainError::Inspect {
            path: path.to_owned(),
            source,
        }),
    }
}

fn copy_file(from: &Path, to: &Path) -> Result<(), CopyFailure> {
    let mut source = File::open(from).map_err(CopyFailure::Source)?;
    let mut destination = File::create_new(to).map_err(CopyFailure::Destination)?;
    copy_contents(&mut source, &mut destination)?;
    destination.flush().map_err(CopyFailure::Destination)
}

fn copy_contents(source: &mut impl Read, destination: &mut File) -> Result<u64, CopyFailure> {
    let mut copied = 0;
    let mut buffer = [0; 8 * 1024];
    loop {
        let read = source.read(&mut buffer).map_err(CopyFailure::Source)?;
        if read == 0 {
            return Ok(copied);
        }
        destination
            .write_all(&buffer[..read])
            .map_err(CopyFailure::Destination)?;
        copied += read as u64;
    }
}

fn append_log(out: &mut File, name: &str, path: &Path) -> Result<(), CopyFailure> {
    let mut log = File::open(path).map_err(CopyFailure::Source)?;
    writeln!(out, "== {name} ==").map_err(CopyFailure::Destination)?;
    if copy_contents(&mut log, out)? > 0
        && !ends_with_newline(&mut log).map_err(CopyFailure::Source)?
    {
        writeln!(out).map_err(CopyFailure::Destination)?;
    }
    Ok(())
}

fn remove_partial(path: &Path) -> Result<(), RetainError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(RetainError::Copy {
            path: path.to_owned(),
            source,
        }),
    }
}

fn ends_with_newline(file: &mut File) -> io::Result<bool> {
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

fn create(path: &Path, source: io::Error) -> RetainError {
    RetainError::Create {
        path: path.to_owned(),
        source,
    }
}
