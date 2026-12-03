use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPath {
    pub repository: PathBuf,
    pub path: PathBuf,
}

impl RepoPath {
    pub fn of(dir: &Path) -> Option<Self> {
        let dir = fs::canonicalize(dir).ok()?;
        for top in dir.ancestors() {
            let dot_git = top.join(".git");
            let repository = if dot_git.is_dir() {
                match common_dir(&dot_git)? {
                    common if is_repository(&dot_git, &common) => common,
                    _ => continue,
                }
            } else if dot_git.is_file() {
                let git_dir = gitfile_target(&dot_git)?;
                let common = common_dir(&git_dir)?;
                if !is_repository(&git_dir, &common) {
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

fn is_repository(git_dir: &Path, common_dir: &Path) -> bool {
    git_dir.join("HEAD").is_file()
        && common_dir.join("objects").is_dir()
        && common_dir.join("refs").is_dir()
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
        write(&git_dir.join("HEAD"), "ref: refs/heads/main\n");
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
        let output = Command::new("git")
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
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        without_line_ending(&String::from_utf8(output.stdout).unwrap()).to_string()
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

        for dir in [
            "main",
            "main/tools",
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
