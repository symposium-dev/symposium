use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use uv_normalize::{ExtraName, GroupName};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Backend {
    #[default]
    Auto,
    Uv,
    #[value(alias = "pip")]
    Environment,
}

/// Python package manager for Symposium (JSON-RPC on stdin/stdout).
#[derive(Debug, Clone, Parser)]
pub struct Options {
    #[arg(long, value_enum, default_value = "auto")]
    pub backend: Backend,
    /// Interpreter executable. Otherwise use the project's or active environment.
    #[arg(long)]
    pub python: Option<PathBuf>,
    /// Base URL of the PyPI JSON API for packages outside this project.
    #[arg(long, default_value = "https://pypi.org")]
    pub registry: url::Url,
    #[arg(long, default_value = "uv")]
    pub uv: PathBuf,
    /// Requirements file, relative to the discovered project. Repeatable.
    #[arg(long = "requirements")]
    pub requirements: Vec<PathBuf>,
    /// Include a root project's dependency group. Repeatable.
    #[arg(long = "group")]
    pub groups: Vec<GroupName>,
    /// Include this optional dependency extra across members. Repeatable.
    #[arg(long = "extra")]
    pub extras: Vec<ExtraName>,
    #[arg(long)]
    pub no_default_groups: bool,
}

#[cfg(test)]
impl Default for Options {
    fn default() -> Self {
        Self::parse_from(["symposium-pm-pypi"])
    }
}
