//! Listing a directory tree without following links.
//!
//! Grading decides what crosses into the grading copy from this listing, so a link is
//! reported as a link and never entered: a link could point anywhere on the machine.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Dir,
    Symlink,
    /// A socket, FIFO, device, or anything else that is neither file, directory, nor link.
    Other,
}

impl EntryKind {
    /// The kind a `FileType` from a lookup that does not follow links describes.
    pub(crate) fn of(file_type: fs::FileType) -> Self {
        if file_type.is_symlink() {
            Self::Symlink
        } else if file_type.is_dir() {
            Self::Dir
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }

    /// The kind of an entry inspected without following it.
    ///
    /// Windows directory junctions and other reparse points are links for traversal
    /// purposes even when [`FileType::is_symlink`] does not identify them as symlinks.
    pub(crate) fn of_metadata(metadata: &fs::Metadata) -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;

            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Self::Symlink;
            }
        }
        Self::of(metadata.file_type())
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::File => "file",
            Self::Dir => "directory",
            Self::Symlink => "symlink",
            Self::Other => "special file",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    /// Relative to the walked root, with `/` between components on every platform.
    pub(crate) path: String,
    pub(crate) kind: EntryKind,
}

#[derive(Debug, Error)]
pub(crate) enum WalkError {
    #[error("cannot list `{path}`")]
    Read {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("cannot inspect `{path}`")]
    Inspect {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("`{path}` is not valid UTF-8")]
    NonUtf8 { path: String },
    #[error("the tree below `{path}` exceeds its entry limit")]
    EntryLimit { path: String },
}

/// Every entry under `root`, depth first and sorted by name within each directory.
/// Directories are listed before their contents; links are listed but not entered.
///
/// # Errors
///
/// When a directory cannot be listed, or a name is not valid UTF-8 and so cannot be
/// matched against `/`-separated patterns. A bounded walk also fails when its shared
/// entry allowance is exhausted.
pub(crate) fn walk(root: &Path) -> Result<Vec<TreeEntry>, WalkError> {
    let mut remaining = usize::MAX;
    walk_bounded(root, &mut remaining)
}

/// Like [`walk`], sharing an entry budget with any other bounded walks that receive
/// `remaining`. The directory iterator is closed before descending, so a deep tree
/// cannot multiply open file descriptors.
pub(crate) fn walk_bounded(
    root: &Path,
    remaining: &mut usize,
) -> Result<Vec<TreeEntry>, WalkError> {
    walk_bounded_where(root, remaining, |_| true)
}

/// Like [`walk_bounded`], omitting an entry and its descendants when `include`
/// returns false for its absolute path.
pub(crate) fn walk_bounded_where(
    root: &Path,
    remaining: &mut usize,
    mut include: impl FnMut(&Path) -> bool,
) -> Result<Vec<TreeEntry>, WalkError> {
    let mut entries = Vec::new();
    let mut stack = vec![Frame::read(root.to_owned(), String::new(), remaining)?];
    while let Some(frame) = stack.last_mut() {
        let Some((name, kind)) = frame.children.next() else {
            stack.pop();
            continue;
        };
        let name = name.into_string().map_err(|name| WalkError::NonUtf8 {
            path: join(&frame.prefix, &name.to_string_lossy()),
        })?;
        let path = join(&frame.prefix, &name);
        let child = frame.dir.join(&name);
        if !include(&child) {
            continue;
        }
        entries.push(TreeEntry {
            path: path.clone(),
            kind,
        });
        if kind == EntryKind::Dir {
            stack.push(Frame::read(child, path, remaining)?);
        }
    }
    Ok(entries)
}

struct Frame {
    dir: PathBuf,
    prefix: String,
    children: std::vec::IntoIter<(std::ffi::OsString, EntryKind)>,
}

impl Frame {
    fn read(dir: PathBuf, prefix: String, remaining: &mut usize) -> Result<Self, WalkError> {
        let shown = if prefix.is_empty() { "." } else { &prefix };
        let read_error = |source| WalkError::Read {
            path: shown.to_owned(),
            source,
        };
        let mut children = fs::read_dir(&dir)
            .map_err(read_error)?
            .take(remaining.saturating_add(1))
            .map(|child| {
                let child = child.map_err(read_error)?;
                // Inspect by name without following it. On Windows, the metadata also
                // exposes directory junctions and other reparse points.
                let metadata =
                    fs::symlink_metadata(child.path()).map_err(|source| WalkError::Inspect {
                        path: join(&prefix, &child.file_name().to_string_lossy()),
                        source,
                    })?;
                Ok((child.file_name(), EntryKind::of_metadata(&metadata)))
            })
            .collect::<Result<Vec<_>, WalkError>>()?;
        if children.len() > *remaining {
            *remaining = 0;
            return Err(WalkError::EntryLimit {
                path: shown.to_owned(),
            });
        }
        *remaining -= children.len();
        children.sort_by(|(left, _), (right, _)| left.cmp(right));
        Ok(Self {
            dir,
            prefix,
            children: children.into_iter(),
        })
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn listing(root: &Path) -> Vec<(String, EntryKind)> {
        walk(root)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.path, entry.kind))
            .collect()
    }

    #[test]
    fn lists_depth_first_in_name_order() {
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("src/nested")).unwrap();
        fs::write(root.path().join("src/nested/deep.rs"), "").unwrap();
        fs::write(root.path().join("src/lib.rs"), "").unwrap();
        fs::write(root.path().join("Cargo.toml"), "").unwrap();

        assert_eq!(
            listing(root.path()),
            [
                ("Cargo.toml".to_owned(), EntryKind::File),
                ("src".to_owned(), EntryKind::Dir),
                ("src/lib.rs".to_owned(), EntryKind::File),
                ("src/nested".to_owned(), EntryKind::Dir),
                ("src/nested/deep.rs".to_owned(), EntryKind::File),
            ]
        );
    }

    #[test]
    fn bounded_walks_share_their_entry_budget() {
        let root = TempDir::new().unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(first.join("one"), "").unwrap();
        fs::write(second.join("two"), "").unwrap();
        let mut remaining = 1;

        assert_eq!(walk_bounded(&first, &mut remaining).unwrap().len(), 1);
        assert!(matches!(
            walk_bounded(&second, &mut remaining),
            Err(WalkError::EntryLimit { .. })
        ));
    }

    #[test]
    fn a_refused_directory_is_not_entered() {
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("ignored/nested")).unwrap();
        fs::write(root.path().join("ignored/nested/file"), "").unwrap();
        fs::write(root.path().join("kept"), "").unwrap();
        let ignored = root.path().join("ignored");
        let mut remaining = 2;

        let entries =
            walk_bounded_where(root.path(), &mut remaining, |path| path != ignored).unwrap();

        assert_eq!(
            entries,
            [TreeEntry {
                path: "kept".to_owned(),
                kind: EntryKind::File,
            }]
        );
    }

    // Creating a symlink on Windows needs developer mode or elevation.
    #[cfg(unix)]
    #[test]
    fn links_are_listed_but_not_entered() {
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        fs::write(outside.path().join("secret"), "").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();

        assert_eq!(
            listing(root.path()),
            [("link".to_owned(), EntryKind::Symlink)]
        );
    }

    #[test]
    fn a_missing_root_is_a_read_error() {
        let root = TempDir::new().unwrap();

        let error = walk(&root.path().join("absent")).unwrap_err();

        assert_eq!(error.to_string(), "cannot list `.`");
    }
}
