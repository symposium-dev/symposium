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
            let git_dir = if dot_git.join("HEAD").is_file() {
                dot_git
            } else if dot_git.is_file() {
                gitfile_target(&dot_git)?
            } else {
                continue;
            };
            return Some(Self {
                repository: fs::canonicalize(common_dir(git_dir)?).ok()?,
                path: dir.strip_prefix(top).ok()?.to_path_buf(),
            });
        }
        None
    }
}

fn gitfile_target(dot_git: &Path) -> Option<PathBuf> {
    let contents = fs::read_to_string(dot_git).ok()?;
    let target = contents.strip_prefix("gitdir: ")?;
    Some(dot_git.parent()?.join(without_line_ending(target)))
}

fn common_dir(git_dir: PathBuf) -> Option<PathBuf> {
    match fs::read_to_string(git_dir.join("commondir")) {
        Ok(relative) => Some(git_dir.join(without_line_ending(&relative))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(git_dir),
        Err(_) => None,
    }
}

fn without_line_ending(text: &str) -> &str {
    text.trim_end_matches(['\n', '\r'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn main_checkout(root: &Path) -> PathBuf {
        write(&root.join("main/.git/HEAD"), "ref: refs/heads/main\n");
        fs::create_dir_all(root.join("main/crates/server")).unwrap();
        fs::canonicalize(root.join("main/.git")).unwrap()
    }

    fn linked_worktree(git_dir: &Path, checkout: &Path, gitdir_line: &str) {
        write(&git_dir.join("commondir"), "../..\n");
        write(&checkout.join(".git"), &format!("gitdir: {gitdir_line}\n"));
        fs::create_dir_all(checkout.join("crates/server")).unwrap();
    }

    fn inside_a_repository(dir: &Path) -> bool {
        dir.ancestors().any(|a| a.join(".git").exists())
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
        write(&tmp.path().join("app.git/HEAD"), "ref: refs/heads/main\n");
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
        write(&host.join("modules/sub/HEAD"), "ref: refs/heads/main\n");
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
    fn a_git_directory_without_head_is_not_a_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = main_checkout(tmp.path());
        fs::create_dir_all(tmp.path().join("main/crates/server/.git")).unwrap();

        assert_eq!(
            RepoPath::of(&tmp.path().join("main/crates/server")),
            Some(RepoPath {
                repository,
                path: PathBuf::from("crates/server"),
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn git_paths_keep_everything_but_the_line_ending() {
        let tmp = tempfile::tempdir().unwrap();
        let git_dir = tmp.path().join("shared.git ");
        write(&git_dir.join("HEAD"), "ref: refs/heads/main\n");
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
