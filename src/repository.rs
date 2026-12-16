use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const HEAD_BYTES_GIT_READS: u64 = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPath {
    pub repository: PathBuf,
    pub path: PathBuf,
}

impl RepoPath {
    pub fn of(dir: &Path) -> Option<Self> {
        Self::find(dir, discovery_across_filesystem())
    }

    fn find(dir: &Path, across_filesystem: bool) -> Option<Self> {
        let dir = fs::canonicalize(dir).ok()?;
        let start_device = device(&dir)?;
        for top in dir.ancestors() {
            if !across_filesystem && top != dir && device(top)? != start_device {
                return None;
            }
            let dot_git = top.join(".git");
            let repository = if dot_git.is_dir() {
                if !is_valid_head(&dot_git.join("HEAD")) {
                    continue;
                }
                match common_dir(&dot_git)? {
                    common if has_objects_and_refs(&common) => common,
                    _ => continue,
                }
            } else if dot_git.is_file() {
                let git_dir = gitfile_target(&dot_git)?;
                if !is_valid_head(&git_dir.join("HEAD")) {
                    return None;
                }
                let common = common_dir(&git_dir)?;
                if !has_objects_and_refs(&common) {
                    return None;
                }
                common
            } else {
                continue;
            };
            return Some(Self {
                repository: fs::canonicalize(repository).ok()?,
                path: dir.strip_prefix(top).ok()?.to_path_buf(),
            });
        }
        None
    }
}

fn discovery_across_filesystem() -> bool {
    std::env::var("GIT_DISCOVERY_ACROSS_FILESYSTEM").is_ok_and(|value| {
        matches!(value.to_ascii_lowercase().as_str(), "true" | "yes" | "on")
            || value.trim().parse::<i64>().is_ok_and(|n| n != 0)
    })
}

#[cfg(unix)]
fn device(dir: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(dir).ok().map(|metadata| metadata.dev())
}

#[cfg(not(unix))]
fn device(_dir: &Path) -> Option<u64> {
    Some(0)
}

fn has_objects_and_refs(common_dir: &Path) -> bool {
    common_dir.join("objects").is_dir() && common_dir.join("refs").is_dir()
}

fn is_valid_head(head: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(head) else {
        return false;
    };
    if metadata.is_symlink() {
        return fs::read_link(head)
            .is_ok_and(|target| target.as_os_str().as_encoded_bytes().starts_with(b"refs/"));
    }
    let mut contents = Vec::new();
    fs::File::open(head)
        .and_then(|file| file.take(HEAD_BYTES_GIT_READS).read_to_end(&mut contents))
        .is_ok_and(|_| names_a_ref(&contents) || names_an_object(&contents))
}

fn names_a_ref(head: &[u8]) -> bool {
    head.strip_prefix(b"ref:").is_some_and(|target| {
        let spaces = target
            .iter()
            .take_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            .count();
        target[spaces..].starts_with(b"refs/")
    })
}

fn names_an_object(head: &[u8]) -> bool {
    const SHORTEST_OBJECT_ID: usize = 40;
    head.get(..SHORTEST_OBJECT_ID)
        .is_some_and(|id| id.iter().all(u8::is_ascii_hexdigit))
}

fn gitfile_target(dot_git: &Path) -> Option<PathBuf> {
    let contents = fs::read_to_string(dot_git).ok()?;
    let target = contents.strip_prefix("gitdir: ")?;
    Some(dot_git.parent()?.join(without_line_ending(target)))
}

fn common_dir(git_dir: &Path) -> Option<PathBuf> {
    match fs::read_to_string(git_dir.join("commondir")) {
        Ok(relative) => Some(git_dir.join(without_line_ending(&relative))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(git_dir.to_path_buf()),
        Err(_) => None,
    }
}

fn without_line_ending(text: &str) -> &str {
    text.trim_end_matches(['\n', '\r'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn init_git_dir(git_dir: &Path) {
        git_dir_with_head(git_dir, "ref: refs/heads/main\n");
    }

    fn git_dir_with_head(git_dir: &Path, head: &str) {
        write(&git_dir.join("HEAD"), head);
        fs::create_dir_all(git_dir.join("objects")).unwrap();
        fs::create_dir_all(git_dir.join("refs")).unwrap();
    }

    fn main_checkout(root: &Path) -> PathBuf {
        init_git_dir(&root.join("main/.git"));
        fs::create_dir_all(root.join("main/crates/server")).unwrap();
        fs::canonicalize(root.join("main/.git")).unwrap()
    }

    fn linked_worktree(git_dir: &Path, checkout: &Path, gitdir_line: &str) {
        write(&git_dir.join("HEAD"), "ref: refs/heads/task\n");
        write(&git_dir.join("commondir"), "../..\n");
        write(&checkout.join(".git"), &format!("gitdir: {gitdir_line}\n"));
        fs::create_dir_all(checkout.join("crates/server")).unwrap();
    }

    fn inside_a_repository(dir: &Path) -> bool {
        dir.ancestors().any(|a| a.join(".git").exists())
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = git_output(dir, args, false);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        without_line_ending(&String::from_utf8(output.stdout).unwrap()).to_string()
    }

    fn git_output(dir: &Path, args: &[&str], across_filesystem: bool) -> std::process::Output {
        let mut command = Command::new("git");
        if across_filesystem {
            command.env("GIT_DISCOVERY_ACROSS_FILESYSTEM", "1");
        } else {
            command.env_remove("GIT_DISCOVERY_ACROSS_FILESYSTEM");
        }
        command
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap()
    }

    fn as_git_finds_it(dir: &Path) -> RepoPath {
        let common = git(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        RepoPath {
            repository: fs::canonicalize(common).unwrap(),
            path: PathBuf::from(git(dir, &["rev-parse", "--show-prefix"])),
        }
    }

    #[test]
    fn finds_the_repository_git_finds() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        fs::create_dir_all(main.join("tools")).unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&main, &["worktree", "add", "-q", "../task"]);
        git(
            &main,
            &["worktree", "add", "-q", ".claude/worktrees/nested"],
        );
        fs::create_dir_all(tmp.path().join("task/tools")).unwrap();
        write(&main.join("tools/.git/HEAD"), "ref: refs/heads/main\n");
        let detached = format!("{}\n", git(&main, &["rev-parse", "HEAD"]));
        let past_what_git_reads = format!("ref:{}refs/heads/main\n", " ".repeat(252));
        for (dir, head) in [
            ("empty-head", ""),
            ("garbage-head", "main\n"),
            ("detached", detached.as_str()),
            ("long-head", past_what_git_reads.as_str()),
            ("head-before-commondir", ""),
        ] {
            git_dir_with_head(&main.join(dir).join(".git"), head);
        }
        fs::create_dir(main.join("head-before-commondir/.git/commondir")).unwrap();

        for dir in [
            "main",
            "main/tools",
            "main/empty-head",
            "main/garbage-head",
            "main/detached",
            "main/long-head",
            "main/head-before-commondir",
            "task",
            "task/tools",
            "main/.claude/worktrees/nested",
        ] {
            let dir = tmp.path().join(dir);
            assert_eq!(
                RepoPath::of(&dir),
                Some(as_git_finds_it(&dir)),
                "{}",
                dir.display()
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stops_at_the_filesystem_boundary_git_stops_at() {
        struct Detach(PathBuf);
        impl Drop for Detach {
            fn drop(&mut self) {
                let _ = Command::new("hdiutil")
                    .args(["detach", "-quiet", "-force"])
                    .arg(&self.0)
                    .status();
            }
        }
        fn hdiutil(args: &[&std::ffi::OsStr]) {
            let status = Command::new("hdiutil").args(args).status().unwrap();
            assert!(status.success(), "hdiutil {args:?} failed");
        }

        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        let mount = main.join("mounted");
        fs::create_dir_all(&mount).unwrap();
        git(&main, &["init", "-q"]);
        let image = tmp.path().join("other-filesystem.dmg");
        hdiutil(&[
            "create".as_ref(),
            "-quiet".as_ref(),
            "-size".as_ref(),
            "2m".as_ref(),
            "-fs".as_ref(),
            "HFS+".as_ref(),
            image.as_os_str(),
        ]);
        hdiutil(&[
            "attach".as_ref(),
            "-quiet".as_ref(),
            "-nobrowse".as_ref(),
            "-mountpoint".as_ref(),
            mount.as_os_str(),
            image.as_os_str(),
        ]);
        let _detach = Detach(mount.clone());
        let workspace = mount.join("crates/server");
        fs::create_dir_all(&workspace).unwrap();

        let stops = git_output(&workspace, &["rev-parse", "--git-common-dir"], false);
        assert!(!stops.status.success());
        assert_eq!(RepoPath::find(&workspace, false), None);

        let across = |args: &[&str]| {
            let output = git_output(&workspace, args, true);
            assert!(output.status.success());
            without_line_ending(&String::from_utf8(output.stdout).unwrap()).to_string()
        };
        assert_eq!(
            RepoPath::find(&workspace, true),
            Some(RepoPath {
                repository: fs::canonicalize(across(&[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-common-dir",
                ]))
                .unwrap(),
                path: PathBuf::from(across(&["rev-parse", "--show-prefix"])),
            })
        );
    }

    #[test]
    fn a_checkout_is_its_own_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = main_checkout(tmp.path());
        assert_eq!(
            RepoPath::of(&tmp.path().join("main")),
            Some(RepoPath {
                repository: repository.clone(),
                path: PathBuf::new(),
            })
        );
        assert_eq!(
            RepoPath::of(&tmp.path().join("main/crates/server")),
            Some(RepoPath {
                repository,
                path: PathBuf::from("crates/server"),
            })
        );
    }

    #[test]
    fn worktrees_share_the_main_checkout_repository() {
        let tmp = tempfile::tempdir().unwrap();
        main_checkout(tmp.path());
        let git_dir = tmp.path().join("main/.git/worktrees/task");
        linked_worktree(
            &git_dir,
            &tmp.path().join("task"),
            &git_dir.display().to_string(),
        );
        linked_worktree(
            &tmp.path().join("main/.git/worktrees/nested"),
            &tmp.path().join("main/.claude/worktrees/nested"),
            "../../../.git/worktrees/nested",
        );

        let main = RepoPath::of(&tmp.path().join("main/crates/server"));
        assert!(main.is_some());
        assert_eq!(RepoPath::of(&tmp.path().join("task/crates/server")), main);
        assert_eq!(
            RepoPath::of(
                &tmp.path()
                    .join("main/.claude/worktrees/nested/crates/server")
            ),
            main
        );
    }

    #[test]
    fn worktrees_of_a_bare_repository_share_it() {
        let tmp = tempfile::tempdir().unwrap();
        init_git_dir(&tmp.path().join("app.git"));
        for name in ["one", "two"] {
            let git_dir = tmp.path().join("app.git/worktrees").join(name);
            linked_worktree(
                &git_dir,
                &tmp.path().join(name),
                &git_dir.display().to_string(),
            );
        }

        let one = RepoPath::of(&tmp.path().join("one")).unwrap();
        assert_eq!(
            one.repository,
            fs::canonicalize(tmp.path().join("app.git")).unwrap()
        );
        assert_eq!(RepoPath::of(&tmp.path().join("two")), Some(one));
    }

    #[test]
    fn a_submodule_is_a_repository_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let host = main_checkout(tmp.path());
        init_git_dir(&host.join("modules/sub"));
        write(
            &tmp.path().join("main/sub/.git"),
            "gitdir: ../.git/modules/sub\n",
        );

        assert_eq!(
            RepoPath::of(&tmp.path().join("main/sub")),
            Some(RepoPath {
                repository: host.join("modules/sub"),
                path: PathBuf::new(),
            })
        );
    }

    #[test]
    fn a_git_directory_git_would_skip_is_not_a_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = main_checkout(tmp.path());
        fs::create_dir_all(tmp.path().join("main/crates/server/.git")).unwrap();
        write(
            &tmp.path().join("main/crates/client/.git/HEAD"),
            "ref: refs/heads/main\n",
        );

        for path in ["crates/server", "crates/client"] {
            assert_eq!(
                RepoPath::of(&tmp.path().join("main").join(path)),
                Some(RepoPath {
                    repository: repository.clone(),
                    path: PathBuf::from(path),
                })
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_head_link_counts_as_git_counts_it() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q"]);
        write(&main.join("elsewhere/HEAD"), "ref: refs/heads/main\n");
        for (dir, target) in [("into-refs", "refs/heads/main"), ("elsewhere", "../HEAD")] {
            let git_dir = main.join(dir).join(".git");
            git_dir_with_head(&git_dir, "");
            fs::remove_file(git_dir.join("HEAD")).unwrap();
            std::os::unix::fs::symlink(target, git_dir.join("HEAD")).unwrap();
            let dir = main.join(dir);
            assert_eq!(
                RepoPath::of(&dir),
                Some(as_git_finds_it(&dir)),
                "{}",
                dir.display()
            );
        }
        assert_ne!(
            RepoPath::of(&main.join("into-refs")),
            RepoPath::of(&main.join("elsewhere"))
        );
    }

    #[test]
    fn a_git_file_naming_no_repository_names_none() {
        let tmp = tempfile::tempdir().unwrap();
        main_checkout(tmp.path());
        write(
            &tmp.path().join("main/stale/HEAD"),
            "ref: refs/heads/main\n",
        );
        write(
            &tmp.path().join("main/crates/server/.git"),
            "gitdir: ../../stale\n",
        );

        assert_eq!(RepoPath::of(&tmp.path().join("main/crates/server")), None);
    }

    #[cfg(unix)]
    #[test]
    fn git_paths_keep_everything_but_the_line_ending() {
        let tmp = tempfile::tempdir().unwrap();
        let git_dir = tmp.path().join("shared.git ");
        init_git_dir(&git_dir);
        write(
            &tmp.path().join("checkout/.git"),
            &format!("gitdir: {}\r\n", git_dir.display()),
        );

        assert_eq!(
            RepoPath::of(&tmp.path().join("checkout")).map(|found| found.repository),
            Some(fs::canonicalize(&git_dir).unwrap())
        );
    }

    #[test]
    fn an_unreadable_commondir_names_no_repository() {
        let tmp = tempfile::tempdir().unwrap();
        main_checkout(tmp.path());
        let git_dir = tmp.path().join("main/.git/worktrees/task");
        linked_worktree(
            &git_dir,
            &tmp.path().join("task"),
            &git_dir.display().to_string(),
        );
        fs::remove_file(git_dir.join("commondir")).unwrap();
        fs::create_dir(git_dir.join("commondir")).unwrap();

        assert_eq!(RepoPath::of(&tmp.path().join("task")), None);
    }

    #[test]
    fn a_directory_outside_git_has_none() {
        let tmp = tempfile::tempdir().unwrap();
        if inside_a_repository(tmp.path()) {
            return;
        }
        assert_eq!(RepoPath::of(tmp.path()), None);
    }
}
