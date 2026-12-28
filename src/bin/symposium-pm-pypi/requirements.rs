//! The deliberately static subset of pip requirement files.

use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use uv_pep508::Requirement;

#[derive(Default, Debug)]
pub struct Requirements {
    pub direct: Vec<Requirement>,
    pub constraints: Vec<Requirement>,
}

impl Requirements {
    pub fn read(&mut self, path: &Path, inputs: &mut Vec<PathBuf>) -> Result<()> {
        self.include(path, false, inputs, &mut HashSet::new())
    }

    fn include(
        &mut self,
        path: &Path,
        constraint: bool,
        inputs: &mut Vec<PathBuf>,
        visiting: &mut HashSet<PathBuf>,
    ) -> Result<()> {
        inputs.push(path.to_owned());
        let canonical = dunce::canonicalize(path)
            .with_context(|| format!("reading requirements {}", path.display()))?;
        ensure!(
            visiting.insert(canonical.clone()),
            "requirements include cycle at {}",
            path.display()
        );
        let text = std::fs::read_to_string(path)?;
        let mut logical = String::new();
        for line in text.lines() {
            let line = line.trim();
            if let Some(prefix) = line.strip_suffix('\\') {
                logical.push_str(prefix);
                logical.push(' ');
                continue;
            }
            logical.push_str(line);
            let line = logical.trim();
            // A URL fragment is not a comment. Quoted marker values are left intact.
            let line = strip_comment(line).trim();
            if !line.is_empty() {
                let nested = include(line, "-r", "--requirement")
                    .map(|file| (file, false))
                    .or_else(|| include(line, "-c", "--constraint").map(|file| (file, true)));
                if let Some((file, constraint)) = nested {
                    self.include(
                        &path.parent().unwrap().join(file),
                        constraint,
                        inputs,
                        visiting,
                    )?;
                } else {
                    ensure!(
                        !line.starts_with('-'),
                        "unsupported pip directive `{line}` in {}",
                        path.display()
                    );
                    // Hashes constrain installation, which this reader never performs.
                    let req = line.split(" --hash=").next().unwrap();
                    let req: Requirement = req.parse().with_context(|| {
                        format!("invalid requirement in {}: {line}", path.display())
                    })?;
                    if constraint {
                        self.constraints.push(req);
                    } else {
                        self.direct.push(req);
                    }
                }
            }
            logical.clear();
        }
        if !logical.is_empty() {
            bail!("unfinished continuation in {}", path.display());
        }
        visiting.remove(&canonical);
        Ok(())
    }
}

fn include<'a>(line: &'a str, short: &str, long: &str) -> Option<&'a str> {
    line.strip_prefix(long)
        .and_then(|s| s.strip_prefix('=').or_else(|| s.strip_prefix(' ')))
        .or_else(|| line.strip_prefix(short))
        .map(str::trim)
}

fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut whitespace = true;
    for (i, c) in line.char_indices() {
        if Some(c) == quote {
            quote = None;
        } else if quote.is_none() && (c == '\'' || c == '"') {
            quote = Some(c);
        } else if quote.is_none() && c == '#' && whitespace {
            return &line[..i];
        }
        whitespace = c.is_whitespace();
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A constraints file can include direct requirements with -r. Inheriting
    /// constraint mode would silently drop those dependencies.
    #[test]
    fn recursive_constraints_and_cycles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("requirements.txt"), "-c constraints.txt\n").unwrap();
        std::fs::write(
            dir.path().join("deps.txt"),
            "Demo_Name>=1 ; python_version >= '3.9' # comment\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("constraints.txt"),
            "demo-name<2\n-r deps.txt\n",
        )
        .unwrap();
        let mut deps = Requirements::default();
        let mut inputs = Vec::new();
        let path = dir.path().join("requirements.txt");
        deps.read(&path, &mut inputs).unwrap();
        assert_eq!(deps.direct.len(), 1);
        assert_eq!(deps.constraints.len(), 1);
        assert_eq!(inputs.len(), 3);
        std::fs::write(dir.path().join("deps.txt"), "-r requirements.txt\n").unwrap();
        assert!(
            deps.read(&path, &mut inputs)
                .unwrap_err()
                .to_string()
                .contains("cycle")
        );
    }

    /// pip resolves relative includes beside the supplied filename. A
    /// symlink can share a requirements file while each project supplies
    /// its own dependencies.
    #[cfg(unix)]
    #[test]
    fn includes_are_relative_to_the_symlink() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let shared = root.join("shared");
        std::fs::create_dir(&shared)?;
        std::fs::write(shared.join("base.txt"), "-r deps.in\n")?;
        std::fs::write(shared.join("deps.in"), "wrong\n")?;
        std::fs::write(root.join("deps.in"), "local\n")?;
        let path = root.join("requirements.txt");
        std::os::unix::fs::symlink(shared.join("base.txt"), &path)?;

        let mut deps = Requirements::default();
        let mut inputs = Vec::new();
        deps.read(&path, &mut inputs)?;
        assert_eq!(deps.direct[0].name.as_ref(), "local");
        assert_eq!(inputs, [path, root.join("deps.in")]);
        Ok(())
    }
}
