//! `cargo xtask build`

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// A program this repository builds.
pub struct Program {
    /// The directory holding its manifest, relative to the repository root.
    pub dir: PathBuf,
    /// The `[lib]` name, which is also the `.so` stem.
    pub lib: String,
    /// Whether it is deployed, or only loaded by the test suite.
    pub deployed: bool,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    crate_types: Vec<String>,
}

/// Every workspace member that builds a loadable program.
///
/// A program under `programs/` is deployed. One anywhere else, which in
/// practice means `tests/`, is built for the test suite but never deployed.
pub fn programs(repo: &Path) -> Result<Vec<Program>> {
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(repo)
        .output()
        .context("running cargo metadata")?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let metadata: Metadata =
        serde_json::from_slice(&out.stdout).context("parsing cargo metadata")?;

    let mut found: Vec<Program> = metadata
        .packages
        .iter()
        .filter_map(|package| {
            let target = package
                .targets
                .iter()
                .find(|t| t.crate_types.iter().any(|c| c == "cdylib"))?;
            let dir = package
                .manifest_path
                .parent()?
                .strip_prefix(&metadata.workspace_root)
                .ok()?
                .to_path_buf();
            Some(Program {
                deployed: dir.starts_with("programs"),
                lib: target.name.replace('-', "_"),
                dir,
            })
        })
        .collect();

    found.sort_by(|a, b| (!a.deployed, &a.dir).cmp(&(!b.deployed, &b.dir)));
    Ok(found)
}

pub fn run(repo: &Path) -> Result<()> {
    let rows: Vec<[String; 3]> = programs(repo)?
        .iter()
        .map(|p| {
            [
                p.dir.display().to_string(),
                p.lib.clone(),
                if p.deployed { "deployed" } else { "test only" }.to_string(),
            ]
        })
        .collect();

    let head = ["program", "lib", "kind"];
    let width = |i: usize| {
        rows.iter()
            .map(|row| row[i].len())
            .chain([head[i].len()])
            .max()
            .unwrap_or_default()
    };
    let (a, b, c) = (width(0), width(1), width(2));

    println!("  {:<a$}  {:<b$}  {}", head[0], head[1], head[2]);
    println!("  {}  {}  {}", "-".repeat(a), "-".repeat(b), "-".repeat(c));
    for row in &rows {
        println!("  {:<a$}  {:<b$}  {}", row[0], row[1], row[2]);
    }
    Ok(())
}
