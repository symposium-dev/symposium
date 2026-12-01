use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

#[derive(Parser)]
#[command(name = "cargo task", about = "Build and preview both books")]
struct Args {
    #[command(subcommand)]
    command: DocsCommand,
}

#[derive(Subcommand)]
enum DocsCommand {
    /// Build the user guide and anchorbook into book/
    Build,
    /// Build both books and serve them locally using Python 3
    Serve {
        #[arg(short, long, default_value_t = 3002, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
    },
}

pub fn run(args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let args = Args::parse_from(std::iter::once("cargo task".to_owned()).chain(args));
    let project_root = crate::project_root();
    build(&project_root)?;

    if let DocsCommand::Serve { port } = args.command {
        println!("User guide: http://localhost:{port}/");
        println!("Anchorbook: http://localhost:{port}/anchorbook/");
        println!("Contribution guide: http://localhost:{port}/anchorbook/contributing.html");
        println!("After edits, run `cargo task build` and refresh. Press Ctrl-C to stop.");

        let python = if cfg!(windows) { "python" } else { "python3" };
        let status = Command::new(python)
            .args(["-m", "http.server"])
            .arg(port.to_string())
            .args(["--bind", "127.0.0.1", "--directory"])
            .arg(project_root.join("book"))
            .status()
            .context("could not start the preview server; install Python 3")?;
        if !status.success() {
            bail!("preview server exited with {status}");
        }
    }

    Ok(())
}

fn build(project_root: &Path) -> anyhow::Result<()> {
    let tools_path = ensure_book_tools(project_root)?;
    for (source, destination) in [(".", "book"), ("anchor-book", "book/anchorbook")] {
        let status = Command::new("mdbook")
            .current_dir(project_root)
            .env("PATH", &tools_path)
            .args(["build", source, "--dest-dir"])
            .arg(project_root.join(destination))
            .status()
            .context("could not run mdbook after preparing the book tools")?;
        if !status.success() {
            bail!("building {source} failed with {status}");
        }
    }
    Ok(())
}

fn ensure_book_tools(project_root: &Path) -> anyhow::Result<OsString> {
    let install_root = project_root.join("target/book-tools");
    let current_path = env::var_os("PATH").unwrap_or_default();
    let tools_path = env::join_paths(
        std::iter::once(install_root.join("bin")).chain(env::split_paths(&current_path)),
    )
    .context("could not construct PATH for the book tools")?;

    for (package, binary, version) in [
        ("mdbook", "mdbook", "0.5.4"),
        ("mdbook-mermaid", "mdbook-mermaid", "0.17.1"),
        ("anchor-book", "anchorbook", "0.1.0"),
    ] {
        let installed = Command::new(binary)
            .env("PATH", &tools_path)
            .arg("--version")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .split_whitespace()
                        .nth(1)
                        .is_some_and(|reported| reported.trim_start_matches('v') == version)
            });
        if installed {
            continue;
        }

        println!("Installing {package} {version} for the documentation build...");
        let status = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .current_dir(project_root)
            .args(["install", "--locked", "--force", "--version", version])
            .arg("--root")
            .arg(&install_root)
            .arg("--target-dir")
            .arg(install_root.join("build"))
            .arg(package)
            .status()
            .with_context(|| format!("could not install {package} {version}"))?;
        if !status.success() {
            bail!("installing {package} {version} failed with {status}");
        }
    }
    Ok(tools_path)
}
