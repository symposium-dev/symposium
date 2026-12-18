//! Skill copies observed in a client's project skill directory.
//!
//! The skill directory is agent-writable evidence. This reader discovers its bounded
//! namespace once, then keeps every marked copy that can belong to each expected
//! skill, how it compared with the trusted task source, and every gap that prevents
//! absence or mismatch from being conclusive. It does not decide `installed` or
//! `not_installed`.
//!
//! Destination discovery and candidate comparison never follow links. Trusted source
//! comparison resolves and hashes the source once as Symposium materializes it, then
//! compares that prepared tree with each candidate's literal tree. All candidates
//! for one claim share entry and content budgets. The comparison walk is independent
//! of the product implementation, so a producer bug is not automatically reproduced
//! here. The git cache's root metadata file is source bookkeeping, not materialized
//! content; the same name in a candidate remains an extra entry.
//! The caller must have established that the trial is quiescent before scanning, so
//! an agent process cannot replace a checked path before it is opened.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use crate::digest::{self, Digest};
use crate::skill_md::{self, MAX_SKILL_MD};
use crate::task::SkillName;
use crate::tree::EntryKind as LiteralKind;

use super::file;

/// The marker sync leaves in every directory it installs.
pub(crate) const MARKER: &str = ".symposium";
/// The `.gitignore` sync leaves beside it, and what it writes there.
pub(crate) const GITIGNORE: &str = ".gitignore";
pub(crate) const GITIGNORE_CONTENTS: &[u8] = b"*\n";
/// Bookkeeping stored beside a git-cached source, but never materialized by sync.
pub(crate) const GIT_CACHE_META: &str = ".symposium-cache-meta.json";

/// More entries than a bounded evaluation should need in one skill namespace.
///
/// The budget is shared by the top-level skill directory and every native bundle it
/// opens, so many bundles cannot multiply the amount of post-session work.
const MAX_NAMESPACE_ENTRIES: usize = 4 * 1024;

/// The most content entries one candidate or trusted source may contribute to a
/// comparison. The agent controls candidate contents, so comparison needs a separate
/// bound from namespace discovery.
const MAX_COPY_ENTRIES: usize = 16 * 1024;

/// The most file content one trusted source or all of one claim's candidates may
/// require the observer to hash.
const MAX_COPY_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct Limits {
    source_entries: usize,
    comparison_entries: usize,
    source_bytes: u64,
    comparison_bytes: u64,
}

const LIMITS: Limits = Limits {
    source_entries: MAX_COPY_ENTRIES,
    comparison_entries: MAX_COPY_ENTRIES,
    source_bytes: MAX_COPY_BYTES,
    comparison_bytes: MAX_COPY_BYTES,
};

/// The files sync adds, which are not skill content.
const MANAGED: [&str; 2] = [MARKER, GITIGNORE];

/// Every candidate copy for one skill, and whether the whole namespace was observable.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "installed-skill observations must be interpreted or reported"]
pub(crate) struct InstalledCopies {
    observations: Vec<CopyObservation>,
    completeness: Completeness,
    comparison_basis: ComparisonBasis,
}

impl InstalledCopies {
    #[cfg(test)]
    pub(crate) fn new(
        observations: Vec<CopyObservation>,
        completeness: Completeness,
        comparison_basis: ComparisonBasis,
    ) -> Self {
        Self {
            observations,
            completeness,
            comparison_basis,
        }
    }

    pub(crate) fn observations(&self) -> &[CopyObservation] {
        &self.observations
    }

    pub(crate) fn completeness(&self) -> &Completeness {
        &self.completeness
    }

    pub(crate) fn comparison_basis(&self) -> ComparisonBasis {
        self.comparison_basis
    }
}

/// One marked copy that can belong to the expected skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopyObservation {
    pub(crate) source: InstallSource,
    pub(crate) comparison: CopyComparison,
}

/// How a candidate compared with the trusted source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyComparison {
    Matching,
    Differing,
    /// No unique trusted source was available, so content was not compared.
    NotCompared,
}

/// Whether comparison with the task's trusted source was required and possible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComparisonBasis {
    NotRequired,
    Available,
    Unavailable { reason: SourceGapReason },
}

/// Why the trusted source could not be prepared for comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceGapReason {
    NotProvided,
    Unreadable,
    ScanLimitExceeded,
    SizeLimitExceeded,
}

/// The trusted source requested for one assertion.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TrustedSource<'a> {
    Path(&'a Path),
    NotRequired,
    Missing,
}

impl<'a> TrustedSource<'a> {
    pub(crate) fn required(source: Option<&'a Path>) -> Self {
        source.map_or(Self::Missing, Self::Path)
    }
}

/// Whether an absent or non-matching copy is meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Completeness {
    Complete {
        source: InstallSource,
    },
    Incomplete {
        first: EvidenceGap,
        additional: Vec<EvidenceGap>,
    },
}

impl Completeness {
    fn from_scan(source: InstallSource, gaps: Vec<EvidenceGap>) -> Self {
        let mut gaps = gaps.into_iter();
        match gaps.next() {
            None => Self::Complete { source },
            Some(first) => Self::Incomplete {
                first,
                additional: gaps.collect(),
            },
        }
    }

    pub(crate) fn gaps(&self) -> impl Iterator<Item = &EvidenceGap> {
        let (first, additional) = match self {
            Self::Complete { .. } => (None, &[][..]),
            Self::Incomplete { first, additional } => (Some(first), additional.as_slice()),
        };
        first.into_iter().chain(additional)
    }
}

/// One path in the retained submission namespace, with `/` separators.
///
/// A gap source need not survive retention. Every readable copy observation does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallSource(String);

impl InstallSource {
    fn submission() -> Self {
        Self("submission".to_owned())
    }

    fn root(skill_dir: &str) -> Self {
        Self::submission().child(skill_dir)
    }

    fn child(&self, relative: &str) -> Self {
        Self(format!("{}/{relative}", self.0))
    }

    #[cfg(test)]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn named(path: &str) -> Self {
        Self(path.to_owned())
    }
}

/// One place where the skill namespace could not be fully observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EvidenceGap {
    pub(crate) source: InstallSource,
    pub(crate) reason: GapReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GapReason {
    /// A directory on the way to the skill namespace was a link, Windows reparse
    /// point, or another entry the observer must not traverse.
    NotDirectory,
    /// A directory entry or candidate could not be inspected or compared safely.
    Unreadable,
    /// A hashed candidate had no readable skill identity.
    Unidentified,
    /// The namespace contained more entries than this observer will inspect.
    ScanLimitExceeded,
    /// Comparing candidate contents would require hashing more bytes than allowed.
    SizeLimitExceeded,
    /// A relevant entry had no stable UTF-8 name for `result.json`.
    UnrepresentableEntry,
}

/// One bounded observation of a client's project skill namespace.
///
/// Discovery is independent of any expected skill. All installation claims can
/// therefore reuse one directory enumeration and one reading of each native bundle
/// manifest.
pub(crate) struct InstalledNamespace {
    root: InstallSource,
    entries: Vec<NamespaceEntry>,
    gaps: Vec<EvidenceGap>,
}

impl InstalledNamespace {
    pub(crate) fn read(project: &Path, skill_dir: &str) -> Self {
        let root = InstallSource::root(skill_dir);
        let skills = match skill_directory(project, skill_dir, &root) {
            Way::Ready(skills) => skills,
            Way::Missing => {
                return Self {
                    root,
                    entries: Vec::new(),
                    gaps: Vec::new(),
                };
            }
            Way::Gap(gap) => {
                return Self {
                    root,
                    entries: Vec::new(),
                    gaps: vec![gap],
                };
            }
        };
        let mut scan = Scan::new(&skills, root);
        scan.namespace();
        scan.finish()
    }

    pub(crate) fn copies(&self, skill: &SkillName, source: TrustedSource<'_>) -> InstalledCopies {
        self.copies_with_limits(skill, source, LIMITS)
    }

    /// The live paths of every identified candidate for `skill`. Ownership uses the
    /// same bounded namespace observation as the reported installation claims.
    pub(crate) fn loose_candidate_paths(&self, skill: &SkillName) -> Vec<PathBuf> {
        self.candidates(skill)
            .0
            .into_iter()
            .filter(|candidate| candidate.has_managed_files)
            .map(|candidate| candidate.path)
            .collect()
    }

    fn copies_with_limits(
        &self,
        skill: &SkillName,
        source: TrustedSource<'_>,
        limits: Limits,
    ) -> InstalledCopies {
        let (comparison_basis, source) =
            prepared_source(source, limits.source_entries, limits.source_bytes);
        let (candidates, mut gaps) = self.candidates(skill);
        let mut comparison_budget = ComparisonBudget {
            entries: limits.comparison_entries,
            bytes: limits.comparison_bytes,
        };
        let observations = candidates
            .into_iter()
            .map(|candidate| {
                let comparison = match &source {
                    None => CopyComparison::NotCompared,
                    Some(source) => {
                        match same_contents(&candidate.path, source, &mut comparison_budget) {
                            Ok(true) => CopyComparison::Matching,
                            Ok(false) => CopyComparison::Differing,
                            Err(error) => {
                                gaps.push(EvidenceGap {
                                    source: candidate.source.clone(),
                                    reason: error.gap_reason(),
                                });
                                CopyComparison::NotCompared
                            }
                        }
                    }
                };
                CopyObservation {
                    source: candidate.source,
                    comparison,
                }
            })
            .collect();
        sort_gaps(&mut gaps);
        InstalledCopies {
            observations,
            completeness: Completeness::from_scan(self.root.clone(), gaps),
            comparison_basis,
        }
    }

    fn candidates(&self, skill: &SkillName) -> (Vec<Candidate>, Vec<EvidenceGap>) {
        let mut candidates = Vec::new();
        let mut gaps = self.gaps.clone();
        for entry in &self.entries {
            let Some(slot) = slot(&entry.name, skill.as_str()) else {
                continue;
            };
            entry.inspect(slot, skill.as_str(), &mut candidates, &mut gaps);
        }
        candidates.sort_by(|left, right| left.source.0.cmp(&right.source.0));
        sort_gaps(&mut gaps);
        (candidates, gaps)
    }
}

struct NamespaceEntry {
    path: PathBuf,
    source: InstallSource,
    name: String,
    require_marker: bool,
}

impl NamespaceEntry {
    fn inspect(
        &self,
        slot: Slot,
        skill: &str,
        candidates: &mut Vec<Candidate>,
        gaps: &mut Vec<EvidenceGap>,
    ) {
        let relevant = real_directory(&self.path).and_then(|directory| {
            if directory && self.require_marker {
                marked(&self.path)
            } else {
                Ok(directory)
            }
        });
        match relevant {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => {
                gaps.push(EvidenceGap {
                    source: self.source.clone(),
                    reason: GapReason::Unreadable,
                });
                return;
            }
        }
        match slot {
            Slot::Plain => candidates.push(self.candidate()),
            Slot::Hashed => match identity(&self.path, skill) {
                Ok(Identity::Expected) => candidates.push(self.candidate()),
                Ok(Identity::Other) => {}
                Ok(Identity::Unknown) => gaps.push(EvidenceGap {
                    source: self.source.clone(),
                    reason: GapReason::Unidentified,
                }),
                Err(_) => gaps.push(EvidenceGap {
                    source: self.source.clone(),
                    reason: GapReason::Unreadable,
                }),
            },
        }
    }

    fn candidate(&self) -> Candidate {
        Candidate {
            path: self.path.clone(),
            source: self.source.clone(),
            has_managed_files: self.require_marker,
        }
    }
}

enum Way {
    Ready(PathBuf),
    Missing,
    Gap(EvidenceGap),
}

/// Finds the client skill directory without following an agent-created link in any
/// component. The sandbox prevents replacement of `project` through its parent.
fn skill_directory(project: &Path, skill_dir: &str, root: &InstallSource) -> Way {
    match fs::symlink_metadata(project) {
        Ok(metadata) if LiteralKind::of_metadata(&metadata) == LiteralKind::Dir => {}
        Ok(_) => {
            return Way::Gap(EvidenceGap {
                source: InstallSource::submission(),
                reason: GapReason::NotDirectory,
            });
        }
        Err(_) => {
            return Way::Gap(EvidenceGap {
                source: InstallSource::submission(),
                reason: GapReason::Unreadable,
            });
        }
    }

    let mut path = project.to_owned();
    let mut source = InstallSource::submission();
    let mut saw_component = false;
    for component in Path::new(skill_dir).components() {
        let Component::Normal(name) = component else {
            return Way::Gap(EvidenceGap {
                source: root.clone(),
                reason: GapReason::UnrepresentableEntry,
            });
        };
        let Some(name) = name.to_str() else {
            return Way::Gap(EvidenceGap {
                source: root.clone(),
                reason: GapReason::UnrepresentableEntry,
            });
        };
        saw_component = true;
        path.push(name);
        source = source.child(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if LiteralKind::of_metadata(&metadata) == LiteralKind::Dir => {}
            Ok(_) => {
                return Way::Gap(EvidenceGap {
                    source,
                    reason: GapReason::NotDirectory,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Way::Missing,
            Err(_) => {
                return Way::Gap(EvidenceGap {
                    source,
                    reason: GapReason::Unreadable,
                });
            }
        }
    }
    if saw_component {
        Way::Ready(path)
    } else {
        Way::Gap(EvidenceGap {
            source: root.clone(),
            reason: GapReason::UnrepresentableEntry,
        })
    }
}

struct Candidate {
    path: PathBuf,
    source: InstallSource,
    /// Loose copies own their marker and `.gitignore`; a native payload inherits
    /// those files from its bundle root and is authenticated with the whole bundle.
    has_managed_files: bool,
}

struct Scan<'a> {
    skills: &'a Path,
    root: InstallSource,
    remaining: usize,
    entries: Vec<NamespaceEntry>,
    gaps: Vec<EvidenceGap>,
}

impl<'a> Scan<'a> {
    fn new(skills: &'a Path, root: InstallSource) -> Self {
        Self {
            skills,
            root,
            remaining: MAX_NAMESPACE_ENTRIES,
            entries: Vec::new(),
            gaps: Vec::new(),
        }
    }

    fn namespace(&mut self) {
        let entries = match self.entries(self.skills, self.root.clone(), true) {
            Some(entries) => entries,
            None => return,
        };
        for entry in entries {
            if let Err(error) = self.inspect(entry) {
                self.gap(error.source, error.reason);
            }
        }
    }

    fn inspect(&mut self, entry: fs::DirEntry) -> Result<(), ScanGap> {
        // The marker belongs to a native bundle, not to each nested skill. Never
        // follow a linked bundle or skills directory while discovering payloads.
        let path = entry.path();
        let source = self.source(&path)?;
        let bundled = native_bundle(&path).map_err(|_| ScanGap::unreadable(source.clone()))?;
        if bundled {
            let nested = path.join("skills");
            if !real_directory(&nested).map_err(|_| ScanGap::unreadable(source.clone()))? {
                return Err(ScanGap::unreadable(source));
            }
            let Some(children) = self.entries(&nested, source.clone(), false) else {
                return Ok(());
            };
            for child in children {
                match self.candidate(child, false) {
                    Ok(()) => {}
                    Err(error) => self.gap(error.source, error.reason),
                }
            }
        } else {
            self.candidate(entry, true)?;
        }
        Ok(())
    }

    /// Lists one directory within the shared budget. A missing root is a complete
    /// empty namespace; every other listing failure is a gap.
    fn entries(
        &mut self,
        dir: &Path,
        source: InstallSource,
        root: bool,
    ) -> Option<Vec<fs::DirEntry>> {
        let read = match fs::read_dir(dir) {
            Ok(read) => read,
            Err(error) if root && error.kind() == io::ErrorKind::NotFound => {
                return Some(Vec::new());
            }
            Err(_) => {
                self.gap(source, GapReason::Unreadable);
                return None;
            }
        };
        let mut read = read
            .take(self.remaining.saturating_add(1))
            .collect::<Vec<_>>();
        if read.len() > self.remaining {
            self.gap(source, GapReason::ScanLimitExceeded);
            self.remaining = 0;
            return None;
        }
        self.remaining -= read.len();

        let mut entries = Vec::with_capacity(read.len());
        for entry in read.drain(..) {
            match entry {
                Ok(entry) => entries.push(entry),
                Err(_) => self.gap(source.clone(), GapReason::Unreadable),
            }
        }
        entries.sort_by_key(fs::DirEntry::file_name);
        Some(entries)
    }

    fn candidate(&mut self, entry: fs::DirEntry, require_marker: bool) -> Result<(), ScanGap> {
        let path = entry.path();
        let source = self.source(&path)?;
        let name = entry
            .file_name()
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| ScanGap::unrepresentable(source.clone()))?;
        self.entries.push(NamespaceEntry {
            path,
            source,
            name,
            require_marker,
        });
        Ok(())
    }

    fn source(&self, path: &Path) -> Result<InstallSource, ScanGap> {
        let relative = path
            .strip_prefix(self.skills)
            .map_err(|_| ScanGap::unrepresentable(self.root.clone()))?;
        let parts = relative
            .components()
            .map(|component| match component {
                Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| ScanGap::unrepresentable(self.root.clone()))?;
        Ok(self.root.child(&parts.join("/")))
    }

    fn gap(&mut self, source: InstallSource, reason: GapReason) {
        self.gaps.push(EvidenceGap { source, reason });
    }

    fn finish(mut self) -> InstalledNamespace {
        self.entries
            .sort_by(|left, right| left.source.0.cmp(&right.source.0));
        sort_gaps(&mut self.gaps);
        InstalledNamespace {
            root: self.root,
            entries: self.entries,
            gaps: self.gaps,
        }
    }
}

fn sort_gaps(gaps: &mut [EvidenceGap]) {
    gaps.sort_by(|left, right| {
        left.source
            .0
            .cmp(&right.source.0)
            .then(left.reason.cmp(&right.reason))
    });
}

struct ScanGap {
    source: InstallSource,
    reason: GapReason,
}

impl ScanGap {
    fn unreadable(source: InstallSource) -> Self {
        Self {
            source,
            reason: GapReason::Unreadable,
        }
    }

    fn unrepresentable(source: InstallSource) -> Self {
        Self {
            source,
            reason: GapReason::UnrepresentableEntry,
        }
    }
}

/// How a directory's name could hold a skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Plain,
    /// `<skill>-<8 lowercase hex>`, which may also be another skill's own name.
    Hashed,
}

fn slot(name: &str, skill: &str) -> Option<Slot> {
    match name.strip_prefix(skill)? {
        "" => Some(Slot::Plain),
        rest => {
            let hash = rest.strip_prefix('-')?;
            let lower_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
            (hash.len() == 8 && hash.bytes().all(lower_hex)).then_some(Slot::Hashed)
        }
    }
}

/// Whether `dir` holds a real marker file without following a submission-controlled
/// link or Windows reparse point.
fn marked(dir: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(dir.join(MARKER)) {
        Ok(metadata) => Ok(LiteralKind::of_metadata(&metadata) == LiteralKind::File),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether the named entry is a directory rather than a link or Windows reparse point.
fn real_directory(path: &Path) -> io::Result<bool> {
    Ok(LiteralKind::of_metadata(&fs::symlink_metadata(path)?) == LiteralKind::Dir)
}

/// Whether a top-level entry has the shape of a native agent plugin bundle.
fn native_bundle(path: &Path) -> io::Result<bool> {
    if !real_directory(path)? || !marked(path)? || exists_without_following(&path.join("SKILL.md"))?
    {
        return Ok(false);
    }
    let metadata = match fs::symlink_metadata(path.join(".claude-plugin")) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if LiteralKind::of_metadata(&metadata) != LiteralKind::Dir {
        return Ok(false);
    }
    Ok(file::read(&path.join(".claude-plugin/plugin.json"), 64 * 1024)?.is_some())
}

fn exists_without_following(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whose copy a `<name>-<hash>` directory is.
enum Identity {
    Expected,
    Other,
    Unknown,
}

fn identity(dir: &Path, skill: &str) -> io::Result<Identity> {
    let Some(bytes) = file::read(&dir.join("SKILL.md"), MAX_SKILL_MD)? else {
        return Ok(Identity::Unknown);
    };
    let text = String::from_utf8(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(match skill_md::name(&text) {
        Some(name) if name == skill => Identity::Expected,
        Some(_) => Identity::Other,
        None => Identity::Unknown,
    })
}

/// A directory or a file, the only entries sync reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dir,
    File(u64),
    /// A link, reparse point, or special entry in the submission copy. Symposium's
    /// copy materializes files and directories, so this can never match its output.
    Unexpected,
}

/// The trusted source, resolved and hashed once before any candidate is compared.
struct PreparedSource {
    entries: Vec<(PathBuf, Kind)>,
    files: Vec<(PathBuf, Digest)>,
    bytes: u64,
}

impl PreparedSource {
    fn read(root: &Path, entry_limit: usize, byte_limit: u64) -> Result<Self, SourceGapReason> {
        let entries = resolved_source_with_limit(root, entry_limit)
            .map_err(|error| error.source_gap_reason())?;
        let bytes = content_bytes(&entries).map_err(|error| error.source_gap_reason())?;
        if bytes > byte_limit {
            return Err(SourceGapReason::SizeLimitExceeded);
        }
        let files = entries
            .iter()
            .filter_map(|(path, kind)| matches!(kind, Kind::File(_)).then_some(path))
            .map(|path| {
                digest::file(&root.join(path))
                    .map(|digest| (path.clone(), digest))
                    .map_err(|_| SourceGapReason::Unreadable)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            entries,
            files,
            bytes,
        })
    }
}

fn prepared_source(
    source: TrustedSource<'_>,
    entry_limit: usize,
    byte_limit: u64,
) -> (ComparisonBasis, Option<PreparedSource>) {
    match source {
        TrustedSource::NotRequired => (ComparisonBasis::NotRequired, None),
        TrustedSource::Missing => (
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::NotProvided,
            },
            None,
        ),
        TrustedSource::Path(path) => match PreparedSource::read(path, entry_limit, byte_limit) {
            Ok(source) => (ComparisonBasis::Available, Some(source)),
            Err(reason) => (ComparisonBasis::Unavailable { reason }, None),
        },
    }
}

enum CompareError {
    Unreadable,
    EntryLimit,
    SizeLimit,
}

impl CompareError {
    fn gap_reason(&self) -> GapReason {
        match self {
            Self::Unreadable => GapReason::Unreadable,
            Self::EntryLimit => GapReason::ScanLimitExceeded,
            Self::SizeLimit => GapReason::SizeLimitExceeded,
        }
    }

    fn source_gap_reason(&self) -> SourceGapReason {
        match self {
            Self::Unreadable => SourceGapReason::Unreadable,
            Self::EntryLimit => SourceGapReason::ScanLimitExceeded,
            Self::SizeLimit => SourceGapReason::SizeLimitExceeded,
        }
    }
}

impl From<io::Error> for CompareError {
    fn from(_: io::Error) -> Self {
        Self::Unreadable
    }
}

/// Every directory and file under `root` as sync reads it, in name order, without
/// sync's own top-level files.
fn resolved_source_with_limit(
    root: &Path,
    limit: usize,
) -> Result<Vec<(PathBuf, Kind)>, CompareError> {
    let mut entries = Vec::new();
    let mut remaining = limit;
    let mut ancestors = vec![fs::canonicalize(root)?];
    let mut stack = vec![Frame::read(
        root.to_owned(),
        PathBuf::new(),
        &mut remaining,
    )?];
    while let Some(frame) = stack.last_mut() {
        let Some(child) = frame.children.next() else {
            stack.pop();
            ancestors.pop();
            continue;
        };
        let path = child.path();
        let relative = frame.relative.join(child.file_name());
        // Production rejects this path before entering it, so a malicious directory
        // with the reserved name cannot turn bookkeeping into skill content.
        if relative == Path::new(GIT_CACHE_META) {
            continue;
        }
        // `fs::metadata` follows a link; one that leads nowhere is skipped.
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_)
                if LiteralKind::of_metadata(&fs::symlink_metadata(&path)?)
                    == LiteralKind::Symlink =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if metadata.is_dir() {
            let canonical = fs::canonicalize(&path)?;
            if ancestors.contains(&canonical) {
                continue;
            }
            entries.push((relative.clone(), Kind::Dir));
            let nested = Frame::read(path, relative, &mut remaining)?;
            ancestors.push(canonical);
            stack.push(nested);
        } else if metadata.is_file() {
            entries.push((relative, Kind::File(metadata.len())));
        }
    }
    entries.retain(|(path, _)| !managed_source_entry(path));
    Ok(entries)
}

/// Top-level files that production sync does not materialize from a source.
fn managed_source_entry(path: &Path) -> bool {
    path.components().count() == 1
        && path
            .file_name()
            .is_some_and(|name| MANAGED.iter().any(|managed| name == *managed))
}

/// Every entry under an agent-modifiable candidate, without following links or
/// Windows reparse points. Unexpected entries remain in the listing so they make the
/// copy differ from Symposium's materialized source.
fn literal_candidate(
    root: &Path,
    budget: &mut ComparisonBudget,
) -> Result<Vec<(PathBuf, Kind)>, CompareError> {
    let mut entries = Vec::new();
    let mut stack = vec![Frame::read(
        root.to_owned(),
        PathBuf::new(),
        &mut budget.entries,
    )?];
    while let Some(frame) = stack.last_mut() {
        let Some(child) = frame.children.next() else {
            stack.pop();
            continue;
        };
        let path = child.path();
        let relative = frame.relative.join(child.file_name());
        let metadata = fs::symlink_metadata(&path)?;
        match LiteralKind::of_metadata(&metadata) {
            LiteralKind::Dir => {
                entries.push((relative.clone(), Kind::Dir));
                stack.push(Frame::read(path, relative, &mut budget.entries)?);
            }
            LiteralKind::File => entries.push((relative, Kind::File(metadata.len()))),
            LiteralKind::Symlink | LiteralKind::Other => {
                entries.push((relative, Kind::Unexpected));
            }
        }
    }
    entries.retain(|(path, _)| {
        !(path.components().count() == 1
            && path
                .file_name()
                .is_some_and(|name| MANAGED.iter().any(|managed| name == *managed)))
    });
    Ok(entries)
}

fn content_bytes(entries: &[(PathBuf, Kind)]) -> Result<u64, CompareError> {
    entries
        .iter()
        .try_fold(0_u64, |bytes, (_, kind)| match kind {
            Kind::File(len) => bytes.checked_add(*len).ok_or(CompareError::SizeLimit),
            Kind::Dir | Kind::Unexpected => Ok(bytes),
        })
}

struct ComparisonBudget {
    entries: usize,
    bytes: u64,
}

impl ComparisonBudget {
    fn charge(&mut self, bytes: u64) -> Result<(), CompareError> {
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .ok_or(CompareError::SizeLimit)?;
        Ok(())
    }
}

struct Frame {
    relative: PathBuf,
    children: std::vec::IntoIter<fs::DirEntry>,
}

impl Frame {
    fn read(dir: PathBuf, relative: PathBuf, remaining: &mut usize) -> Result<Self, CompareError> {
        let mut children = fs::read_dir(dir)?
            .take(remaining.saturating_add(1))
            .collect::<io::Result<Vec<_>>>()?;
        if children.len() > *remaining {
            *remaining = 0;
            return Err(CompareError::EntryLimit);
        }
        *remaining -= children.len();
        children.sort_by_key(fs::DirEntry::file_name);
        Ok(Self {
            relative,
            children: children.into_iter(),
        })
    }
}

/// Whether `copy` holds what `source` does, read as sync reads them.
fn same_contents(
    copy: &Path,
    source: &PreparedSource,
    budget: &mut ComparisonBudget,
) -> Result<bool, CompareError> {
    let copied = literal_candidate(copy, budget)?;
    if copied != source.entries {
        return Ok(false);
    }
    budget.charge(source.bytes)?;
    for (path, expected) in &source.files {
        if digest::file(&copy.join(path)).map_err(|_| CompareError::Unreadable)? != *expected {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether two files of `len` bytes hold the same bytes, read a chunk at a time.
pub(crate) fn same_bytes(copy: &Path, source: &Path, len: u64) -> io::Result<bool> {
    // One byte past `len` shows a file that grew.
    let limit = len.saturating_add(1);
    let mut copy = File::open(copy)?.take(limit);
    let mut source = File::open(source)?.take(limit);
    let (mut copied, mut original) = ([0; 8192], [0; 8192]);
    loop {
        let read = fill(&mut copy, &mut copied)?;
        let expected = fill(&mut source, &mut original)?;
        if copied[..read] != original[..expected] {
            return Ok(false);
        }
        if read == 0 {
            return Ok(true);
        }
    }
}

fn fill(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn skill() -> SkillName {
        SkillName::new("first-skill").unwrap()
    }

    fn source(root: &Path) -> PathBuf {
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("SKILL.md"), "---\nname: first-skill\n---\n").unwrap();
        source
    }

    fn copy(skills: &Path, name: &str, body: &str) -> PathBuf {
        let copy = skills.join(name);
        fs::create_dir_all(&copy).unwrap();
        fs::write(copy.join("SKILL.md"), body).unwrap();
        fs::write(copy.join(MARKER), "").unwrap();
        fs::write(copy.join(GITIGNORE), GITIGNORE_CONTENTS).unwrap();
        copy
    }

    fn read(
        project: &Path,
        skill_dir: &str,
        skill: &SkillName,
        source: TrustedSource<'_>,
    ) -> InstalledCopies {
        InstalledNamespace::read(project, skill_dir).copies(skill, source)
    }

    fn read_with_limits(
        project: &Path,
        skill_dir: &str,
        skill: &SkillName,
        source: TrustedSource<'_>,
        limits: Limits,
    ) -> InstalledCopies {
        InstalledNamespace::read(project, skill_dir).copies_with_limits(skill, source, limits)
    }

    #[test]
    fn every_candidate_and_its_stable_source_are_retained() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let source = source(root.path());
        copy(
            &skills,
            "first-skill",
            "---\nname: first-skill\n---\nchanged",
        );
        copy(
            &skills,
            "first-skill-0123abcd",
            "---\nname: first-skill\n---\n",
        );

        let copies = read(
            &root.path().join("project"),
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&source),
        );

        assert_eq!(
            copies.observations(),
            [
                CopyObservation {
                    source: InstallSource::named("submission/.claude/skills/first-skill"),
                    comparison: CopyComparison::Differing,
                },
                CopyObservation {
                    source: InstallSource::named("submission/.claude/skills/first-skill-0123abcd"),
                    comparison: CopyComparison::Matching,
                },
            ]
        );
        assert_eq!(
            copies.completeness(),
            &Completeness::Complete {
                source: InstallSource::named("submission/.claude/skills")
            }
        );
        assert_eq!(copies.comparison_basis(), ComparisonBasis::Available);
    }

    #[test]
    fn git_cache_metadata_is_not_part_of_the_trusted_source() {
        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let skills = project.join(".claude/skills");
        let source = source(root.path());
        fs::write(source.join(GIT_CACHE_META), "{\"last-fetch\": 1}").unwrap();
        copy(&skills, "first-skill", "---\nname: first-skill\n---\n");

        let copies = read(
            &project,
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&source),
        );

        assert_eq!(
            copies.observations()[0].comparison,
            CopyComparison::Matching
        );
    }

    #[test]
    fn git_cache_metadata_in_a_candidate_is_an_extra_entry() {
        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let skills = project.join(".claude/skills");
        let source = source(root.path());
        let installed = copy(&skills, "first-skill", "---\nname: first-skill\n---\n");
        fs::write(installed.join(GIT_CACHE_META), "{}").unwrap();

        let copies = read(
            &project,
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&source),
        );

        assert_eq!(
            copies.observations()[0].comparison,
            CopyComparison::Differing
        );
    }

    #[test]
    fn a_directory_at_the_git_cache_metadata_path_is_not_entered() {
        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let skills = project.join(".claude/skills");
        let source = source(root.path());
        fs::create_dir(source.join(GIT_CACHE_META)).unwrap();
        fs::write(
            source.join(GIT_CACHE_META).join("not-skill-content"),
            "large",
        )
        .unwrap();
        copy(&skills, "first-skill", "---\nname: first-skill\n---\n");

        let copies = read(
            &project,
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&source),
        );

        assert_eq!(
            copies.observations()[0].comparison,
            CopyComparison::Matching
        );
    }

    #[test]
    fn one_namespace_observation_serves_multiple_skill_claims() {
        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let bundle = project.join(".claude/skills/example-plugin");
        fs::create_dir_all(bundle.join(".claude-plugin")).unwrap();
        fs::create_dir_all(bundle.join("skills/first-skill")).unwrap();
        fs::create_dir_all(bundle.join("skills/second-skill")).unwrap();
        fs::write(bundle.join(MARKER), "").unwrap();
        fs::write(bundle.join(".claude-plugin/plugin.json"), "{}").unwrap();
        fs::write(
            bundle.join("skills/first-skill/SKILL.md"),
            "---\nname: first-skill\n---\n",
        )
        .unwrap();
        fs::write(
            bundle.join("skills/second-skill/SKILL.md"),
            "---\nname: second-skill\n---\n",
        )
        .unwrap();

        let namespace = InstalledNamespace::read(&project, ".claude/skills");
        fs::remove_file(bundle.join(".claude-plugin/plugin.json")).unwrap();

        let first = namespace.copies(&skill(), TrustedSource::NotRequired);
        let second = namespace.copies(
            &SkillName::new("second-skill").unwrap(),
            TrustedSource::NotRequired,
        );
        assert_eq!(
            first.observations(),
            [CopyObservation {
                source: InstallSource::named(
                    "submission/.claude/skills/example-plugin/skills/first-skill"
                ),
                comparison: CopyComparison::NotCompared,
            }]
        );
        assert_eq!(
            second.observations(),
            [CopyObservation {
                source: InstallSource::named(
                    "submission/.claude/skills/example-plugin/skills/second-skill"
                ),
                comparison: CopyComparison::NotCompared,
            }]
        );
    }

    #[test]
    fn an_unidentified_hashed_copy_is_a_named_gap() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        copy(&skills, "first-skill-0123abcd", "not frontmatter");

        let copies = read(
            &root.path().join("project"),
            ".claude/skills",
            &skill(),
            TrustedSource::NotRequired,
        );

        assert!(copies.observations().is_empty());
        assert_eq!(
            copies.completeness().gaps().collect::<Vec<_>>(),
            [&EvidenceGap {
                source: InstallSource::named("submission/.claude/skills/first-skill-0123abcd"),
                reason: GapReason::Unidentified,
            }]
        );
    }

    #[test]
    fn the_namespace_budget_is_shared_and_reported() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        fs::create_dir_all(skills.join("one")).unwrap();
        fs::create_dir(skills.join("two")).unwrap();
        let source = InstallSource::root(".claude/skills");
        let mut scan = Scan::new(&skills, source.clone());
        scan.remaining = 1;

        scan.namespace();
        let namespace = scan.finish();

        assert!(namespace.entries.is_empty());
        assert_eq!(
            namespace.gaps,
            [EvidenceGap {
                source,
                reason: GapReason::ScanLimitExceeded,
            }]
        );
    }

    #[test]
    fn trusted_source_comparison_has_its_own_budget() {
        let root = TempDir::new().unwrap();
        fs::write(root.path().join("one"), "one").unwrap();

        let (basis, source) = prepared_source(TrustedSource::Path(root.path()), 0, u64::MAX);

        assert_eq!(
            basis,
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::ScanLimitExceeded
            }
        );
        assert!(source.is_none());
    }

    #[test]
    fn trusted_source_content_has_its_own_budget() {
        let root = TempDir::new().unwrap();
        fs::write(root.path().join("one"), "one").unwrap();

        let (basis, source) = prepared_source(TrustedSource::Path(root.path()), 16, 2);

        assert_eq!(
            basis,
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::SizeLimitExceeded
            }
        );
        assert!(source.is_none());
    }

    #[test]
    fn an_unavailable_source_does_not_damage_destination_completeness() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        copy(&skills, "first-skill", "---\nname: first-skill\n---\n");

        let copies = read(
            &root.path().join("project"),
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&root.path().join("missing-source")),
        );

        assert_eq!(
            copies.completeness(),
            &Completeness::Complete {
                source: InstallSource::named("submission/.claude/skills")
            }
        );
        assert_eq!(
            copies.comparison_basis(),
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::Unreadable
            }
        );
        assert_eq!(
            copies.observations(),
            [CopyObservation {
                source: InstallSource::named("submission/.claude/skills/first-skill"),
                comparison: CopyComparison::NotCompared,
            }]
        );
    }

    #[test]
    fn candidate_comparisons_share_one_entry_budget() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let source = source(root.path());
        copy(&skills, "first-skill", "---\nname: first-skill\n---\n");
        copy(
            &skills,
            "first-skill-0123abcd",
            "---\nname: first-skill\n---\n",
        );

        let copies = read_with_limits(
            &root.path().join("project"),
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&source),
            Limits {
                source_entries: 16,
                comparison_entries: 3,
                ..LIMITS
            },
        );

        assert_eq!(
            copies.observations(),
            [
                CopyObservation {
                    source: InstallSource::named("submission/.claude/skills/first-skill"),
                    comparison: CopyComparison::Matching,
                },
                CopyObservation {
                    source: InstallSource::named("submission/.claude/skills/first-skill-0123abcd"),
                    comparison: CopyComparison::NotCompared,
                },
            ]
        );
        assert_eq!(
            copies.completeness().gaps().collect::<Vec<_>>(),
            [&EvidenceGap {
                source: InstallSource::named("submission/.claude/skills/first-skill-0123abcd"),
                reason: GapReason::ScanLimitExceeded,
            }]
        );
    }

    #[test]
    fn candidate_comparisons_share_one_content_budget() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let source = source(root.path());
        fs::write(source.join("payload.bin"), b"payload").unwrap();
        let body = "---\nname: first-skill\n---\n";
        let first = copy(&skills, "first-skill", body);
        let second = copy(&skills, "first-skill-0123abcd", body);
        fs::write(first.join("payload.bin"), b"payload").unwrap();
        for path in ["SKILL.md", "payload.bin"] {
            let second_file = second.join(path);
            if second_file.exists() {
                fs::remove_file(&second_file).unwrap();
            }
            fs::hard_link(first.join(path), second_file).unwrap();
        }
        let source_bytes = fs::metadata(source.join("SKILL.md")).unwrap().len()
            + fs::metadata(source.join("payload.bin")).unwrap().len();

        let copies = read_with_limits(
            &root.path().join("project"),
            ".claude/skills",
            &skill(),
            TrustedSource::Path(&source),
            Limits {
                comparison_bytes: source_bytes,
                ..LIMITS
            },
        );

        assert_eq!(
            copies.observations(),
            [
                CopyObservation {
                    source: InstallSource::named("submission/.claude/skills/first-skill"),
                    comparison: CopyComparison::Matching,
                },
                CopyObservation {
                    source: InstallSource::named("submission/.claude/skills/first-skill-0123abcd"),
                    comparison: CopyComparison::NotCompared,
                },
            ]
        );
        assert_eq!(
            copies.completeness().gaps().collect::<Vec<_>>(),
            [&EvidenceGap {
                source: InstallSource::named("submission/.claude/skills/first-skill-0123abcd"),
                reason: GapReason::SizeLimitExceeded,
            }]
        );
    }

    #[test]
    fn loose_ownership_discovery_returns_live_paths_not_reconstructed_sources() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let plain = copy(&skills, "first-skill", "---\nname: first-skill\n---\n");
        let hashed = copy(
            &skills,
            "first-skill-0123abcd",
            "---\nname: first-skill\n---\n",
        );

        let namespace = InstalledNamespace::read(&root.path().join("project"), ".claude/skills");

        assert_eq!(namespace.loose_candidate_paths(&skill()), [plain, hashed]);
    }

    #[test]
    fn loose_ownership_discovery_leaves_native_payloads_to_the_bundle_check() {
        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let bundle = project.join(".claude/skills/example-plugin");
        fs::create_dir_all(bundle.join(".claude-plugin")).unwrap();
        fs::create_dir_all(bundle.join("skills/first-skill")).unwrap();
        fs::write(bundle.join(MARKER), "").unwrap();
        fs::write(bundle.join(".claude-plugin/plugin.json"), "{}").unwrap();
        fs::write(
            bundle.join("skills/first-skill/SKILL.md"),
            "---\nname: first-skill\n---\n",
        )
        .unwrap();

        let namespace = InstalledNamespace::read(&project, ".claude/skills");

        assert!(namespace.loose_candidate_paths(&skill()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_skill_directory_is_an_incomplete_observation() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let elsewhere = root.path().join("elsewhere");
        fs::create_dir_all(project.join(".claude")).unwrap();
        copy(&elsewhere, "first-skill", "---\nname: first-skill\n---\n");
        symlink(&elsewhere, project.join(".claude/skills")).unwrap();

        let copies = read(
            &project,
            ".claude/skills",
            &skill(),
            TrustedSource::NotRequired,
        );

        assert!(copies.observations().is_empty());
        assert_eq!(
            copies.completeness().gaps().collect::<Vec<_>>(),
            [&EvidenceGap {
                source: InstallSource::named("submission/.claude/skills"),
                reason: GapReason::NotDirectory,
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_parent_is_an_incomplete_observation() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let elsewhere = root.path().join("elsewhere");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(elsewhere.join("skills")).unwrap();
        symlink(&elsewhere, project.join(".claude")).unwrap();

        let copies = read(
            &project,
            ".claude/skills",
            &skill(),
            TrustedSource::NotRequired,
        );

        assert!(copies.observations().is_empty());
        assert_eq!(
            copies.completeness().gaps().collect::<Vec<_>>(),
            [&EvidenceGap {
                source: InstallSource::named("submission/.claude"),
                reason: GapReason::NotDirectory,
            }]
        );
    }
}
