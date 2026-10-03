//! Finding the programs in the workspace.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::manifest::{Entry, Toolchain};
use crate::process;

/// A program this repository builds.
pub struct Program {
    /// The directory holding its manifest, relative to the repository root.
    pub dir: PathBuf,
    /// The `[lib]` name, which is also the `.so` stem.
    pub lib: String,
    /// Whether it goes onchain, or is only built for the test suite.
    pub onchain: bool,
}

/// Every workspace member that builds a loadable program.
///
/// A program under `programs/` goes onchain. One anywhere else, which in
/// practice means `tests/`, is built for the test suite alone.
pub fn all(repo: &Path) -> Result<Vec<Program>> {
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(repo)
        .output()
        .context("running cargo metadata")?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed, {}",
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
                onchain: dir.starts_with("programs"),
                lib: target.name.clone(),
                dir,
            })
        })
        .collect();

    found.sort_by(|a, b| (!a.onchain, &a.dir).cmp(&(!b.onchain, &b.dir)));
    Ok(found)
}

impl Program {
    /// Builds the program into [`artifacts_dir`].
    ///
    /// Fails if:
    /// * The build fails
    /// * It produces anything but an SBPF v3 ELF64
    pub fn build(&self, repo: &Path, toolchain: &Toolchain) -> Result<()> {
        let out = artifacts_dir(repo);
        std::fs::create_dir_all(&out)?;
        process::run(
            Command::new("cargo")
                .current_dir(repo.join(&self.dir))
                .env("CARGO_BUILD_JOBS", "2")
                .env("CARGO_TARGET_DIR", toolchain.sbf_target_dir(repo))
                .args(["build-sbf", "--arch", &toolchain.sbpf_arch, "--sbf-out-dir"])
                .arg(&out),
            &format!("building {}", self.dir.display()),
        )?;

        let artifact = self.artifact(repo);
        let flags = e_flags(&artifact)?;
        if flags != SBPF_V3 {
            bail!(
                "{} is SBPF v{flags}, expected v{SBPF_V3}",
                artifact.display()
            );
        }
        Ok(())
    }

    /// Builds the program's IDL into [`idl_dir`].
    ///
    /// The IDL is what lets non-Rust clients build instructions, and what lets
    /// an explorer decode a transaction rather than show raw bytes. Building it
    /// also type checks the `idl-build` feature.
    ///
    /// Fails if:
    /// * Anchor cannot build an IDL for the program
    pub fn build_idl(&self, repo: &Path) -> Result<()> {
        let out = idl_dir(repo);
        std::fs::create_dir_all(&out)?;
        process::run(
            Command::new("anchor")
                .current_dir(repo)
                .args(["idl", "build", "-p", &self.lib, "-o"])
                .arg(out.join(format!("{}.json", self.lib))),
            &format!("building IDL of {}", self.lib),
        )
    }

    /// The artifact `build` writes.
    pub fn artifact(&self, repo: &Path) -> PathBuf {
        artifacts_dir(repo).join(format!("{}.so", self.lib))
    }
}

/// Where `build` writes the artifacts it makes.
pub fn artifacts_dir(repo: &Path) -> PathBuf {
    repo.join("target/deploy")
}

/// Where `idl` writes the IDLs it makes.
fn idl_dir(repo: &Path) -> PathBuf {
    repo.join("target/idl")
}

/// The ELF `e_flags` value that marks SBPF v3.
const SBPF_V3: u32 = 3;

/// The `e_flags` field sits at this offset of an ELF64 header.
const E_FLAGS_OFFSET: usize = 48;

/// The `e_flags` of an ELF64 file, which for a Solana program is its SBPF
/// version.
///
/// Fails if:
/// * The file does not open or is shorter than its own header
/// * It is not an ELF64, which `e_ident` reports as class 2
fn e_flags(so: &Path) -> Result<u32> {
    let mut file = std::fs::File::open(so).with_context(|| format!("opening {}", so.display()))?;
    let mut header = [0u8; E_FLAGS_OFFSET + 4];
    file.read_exact(&mut header)
        .with_context(|| format!("reading the header of {}", so.display()))?;

    if !header.starts_with(b"\x7fELF") || header[4] != 2 {
        bail!("{} is not an ELF64 file", so.display());
    }
    Ok(u32::from_le_bytes(
        header[E_FLAGS_OFFSET..].try_into().unwrap(),
    ))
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
