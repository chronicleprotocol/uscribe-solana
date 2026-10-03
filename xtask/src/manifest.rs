//! `manifest.toml`, which pins the toolchain and names what we ship.
//!
//! Several files repeat these versions and ids, and a repeatable build needs
//! every one of them to agree. [`Manifest::check_repo_setup`] is what holds
//! them together.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::{process, programs};

/// A tool the host runs a command with.
#[derive(Clone, Copy, Debug)]
pub enum Tool {
    Rust,
    Agave,
    Sbf,
    Anchor,
    SolanaVerify,
}

/// What `manifest.toml` holds.
#[derive(Debug)]
pub struct Manifest {
    pub toolchain: Toolchain,
    pub programs: Vec<Entry>,
}

/// A program this repository ships.
#[derive(Debug)]
pub struct Entry {
    /// Its short name, as the manifest writes it.
    pub name: String,
    /// The `.so` a build writes.
    pub artifact: String,
    /// The address it is deployed at.
    pub id: String,
}

impl Entry {
    /// The `[lib]` name, which `solana-verify` asks for.
    pub fn lib(&self) -> &str {
        self.artifact.strip_suffix(".so").unwrap_or(&self.artifact)
    }

    /// Builds the program in the pinned image, and gives back the hash of
    /// what it wrote.
    ///
    /// A program built on a developer's machine carries that machine's paths
    /// and toolchain, so its bytes are correct but cannot be compared with
    /// anyone else's. `solana-verify` builds in an image pinned by digest,
    /// which makes the bytes the same everywhere and the hash worth publishing.
    ///
    /// Fails if:
    /// * The build fails
    /// * The artifact it wrote does not read back
    pub fn build_verifiable(&self, repo: &Path, toolchain: &Toolchain) -> Result<String> {
        process::run(
            Command::new("solana-verify").current_dir(repo).args([
                "build",
                "--library-name",
                self.lib(),
                "--arch",
                &toolchain.sbpf_arch,
            ]),
            &format!("verifiable build of {}", self.name),
        )?;

        let artifact = programs::artifacts_dir(repo).join(&self.artifact);
        let bytes =
            std::fs::read(&artifact).with_context(|| format!("reading {}", artifact.display()))?;
        let end = bytes.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
        Ok(format!("{:x}", Sha256::digest(&bytes[..end])))
    }
}

/// The versions every build is pinned to.
#[derive(Debug)]
pub struct Toolchain {
    pub rust: String,
    pub agave: String,
    pub build_sbf: String,
    pub platform_tools: String,
    pub anchor: String,
    pub solana_verify: String,
    pub sbpf_arch: String,
}

/// Everything `manifest.toml` holds, once the repository agrees with
/// it.
///
/// Fails if:
/// * The manifest is missing or unreadable
/// * A `[toolchain]` or `[[program]]` field is missing
/// * Any file in the repository repeats a version or an id differently
pub fn load(repo: &Path) -> Result<Manifest> {
    let path = repo.join("manifest.toml");
    let raw =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let doc: toml::Value = raw.parse().context("parsing manifest.toml")?;
    let table = doc
        .get("toolchain")
        .context("no [toolchain] in manifest.toml")?;
    let toolchain = Toolchain {
        rust: toolchain_field(table, "rust")?,
        agave: toolchain_field(table, "agave")?,
        build_sbf: toolchain_field(table, "build_sbf")?,
        platform_tools: toolchain_field(table, "platform_tools")?,
        anchor: toolchain_field(table, "anchor")?,
        solana_verify: toolchain_field(table, "solana_verify")?,
        sbpf_arch: toolchain_field(table, "sbpf_arch")?,
    };

    let entries = doc
        .get("program")
        .and_then(toml::Value::as_array)
        .context("no [[program]] in manifest.toml")?;
    let programs = entries
        .iter()
        .map(|entry| {
            Ok(Entry {
                name: entry_field(entry, "name")?,
                artifact: entry_field(entry, "artifact")?,
                id: entry_field(entry, "id")?,
            })
        })
        .collect::<Result<_>>()?;

    let manifest = Manifest {
        toolchain,
        programs,
    };
    manifest.check_repo_setup(repo)?;
    Ok(manifest)
}

impl Manifest {
    /// Fails unless every file in the repository agree on same version and id.
    ///
    /// Fails if:
    /// * `rust-toolchain.toml` pins another Rust
    /// * `Anchor.toml` pins another Anchor or Agave, or gives a program
    ///   another id
    /// * `Cargo.toml` names another Solana for `solana-verify`
    /// * A program declares an id the manifest does not give it
    fn check_repo_setup(&self, repo: &Path) -> Result<()> {
        self.toolchain.check_rust_toolchain(repo)?;
        self.check_anchor_toml(repo)?;
        self.check_cli_metadata(repo)?;
        self.check_declared_ids()
    }

    /// Fails unless `Anchor.toml` names the pinned versions and gives each
    /// program the manifest's id.
    fn check_anchor_toml(&self, repo: &Path) -> Result<()> {
        let doc: toml::Value = std::fs::read_to_string(repo.join("Anchor.toml"))?
            .parse()
            .context("parsing Anchor.toml")?;

        let table = doc
            .get("toolchain")
            .context("no [toolchain] in Anchor.toml")?;
        for (key, wanted) in [
            ("anchor_version", self.toolchain.anchor.as_str()),
            ("solana_version", self.toolchain.agave.as_str()),
        ] {
            let found = table
                .get(key)
                .and_then(toml::Value::as_str)
                .with_context(|| format!("no toolchain.{key} in Anchor.toml"))?;
            if found != wanted {
                bail!("Anchor.toml {key} is {found}, expected {wanted}");
            }
        }

        let declared = doc
            .get("programs")
            .and_then(|p| p.get("localnet"))
            .context("no [programs.localnet] in Anchor.toml")?;
        for entry in &self.programs {
            let found = declared
                .get(entry.lib())
                .and_then(toml::Value::as_str)
                .with_context(|| format!("no programs.localnet.{} in Anchor.toml", entry.lib()))?;
            if found != entry.id {
                bail!(
                    "Anchor.toml gives {} the id {found}, manifest.toml gives it {}",
                    entry.lib(),
                    entry.id
                );
            }
        }
        Ok(())
    }

    /// Fails unless `[workspace.metadata.cli]` names the pinned Agave.
    fn check_cli_metadata(&self, repo: &Path) -> Result<()> {
        let doc: toml::Value = std::fs::read_to_string(repo.join("Cargo.toml"))?
            .parse()
            .context("parsing Cargo.toml")?;
        let declared = doc
            .get("workspace")
            .and_then(|w| w.get("metadata"))
            .and_then(|m| m.get("cli"))
            .and_then(|c| c.get("solana"))
            .and_then(toml::Value::as_str)
            .context("no workspace.metadata.cli.solana in Cargo.toml")?;
        if declared != self.toolchain.agave {
            bail!(
                "Cargo.toml names Solana {declared}, manifest.toml pins {}",
                self.toolchain.agave
            );
        }
        Ok(())
    }

    /// Fails unless each program declares the manifest's id.
    fn check_declared_ids(&self) -> Result<()> {
        for entry in &self.programs {
            let declared = declared_id(&entry.name)
                .with_context(|| format!("xtask knows no program named {}", entry.name))?;
            if declared != entry.id {
                bail!(
                    "{} declares {declared}, manifest.toml gives it {}",
                    entry.name,
                    entry.id
                );
            }
        }
        Ok(())
    }
}

impl Toolchain {
    /// Where `cargo build-sbf` keeps its intermediates.
    ///
    /// The pinned versions are in the path, so artifacts of one toolchain are
    /// never handed to another.
    pub fn sbf_target_dir(&self, repo: &Path) -> PathBuf {
        repo.join("target/sbf").join(format!(
            "agave-{}-build-sbf-{}-platform-{}-{}",
            self.agave, self.build_sbf, self.platform_tools, self.sbpf_arch
        ))
    }

    /// Fails unless this machine carries each of `tools` at the pinned
    /// version.
    pub fn check_machine_setup(&self, tools: &[Tool]) -> Result<()> {
        for tool in tools {
            match tool {
                Tool::Rust => require_version(
                    "rustc",
                    &version_output("rustc", &["--version"])?,
                    &self.rust,
                )?,
                Tool::Agave => require_version(
                    "solana",
                    &version_output("solana", &["--version"])?,
                    &self.agave,
                )?,
                Tool::Sbf => {
                    let sbf = version_output("cargo", &["build-sbf", "--version"])?;
                    require_version("cargo build-sbf", &sbf, &self.build_sbf)?;
                    require_version("platform-tools", &sbf, &self.platform_tools)?;
                }
                Tool::Anchor => require_version(
                    "anchor",
                    &version_output("anchor", &["--version"])?,
                    &self.anchor,
                )?,
                Tool::SolanaVerify => require_version(
                    "solana-verify",
                    &version_output("solana-verify", &["--version"])?,
                    &self.solana_verify,
                )?,
            }
        }
        Ok(())
    }

    /// Fails unless `rust-toolchain.toml` names the pinned Rust.
    fn check_rust_toolchain(&self, repo: &Path) -> Result<()> {
        let doc: toml::Value = std::fs::read_to_string(repo.join("rust-toolchain.toml"))?
            .parse()
            .context("parsing rust-toolchain.toml")?;
        let channel = doc
            .get("toolchain")
            .and_then(|t| t.get("channel"))
            .and_then(toml::Value::as_str)
            .context("no toolchain.channel in rust-toolchain.toml")?;
        if channel != self.rust {
            bail!(
                "rust-toolchain.toml pins {channel}, manifest.toml pins {}",
                self.rust
            );
        }
        Ok(())
    }
}

/// The id a program declares, by the name the manifest gives it.
fn declared_id(name: &str) -> Option<String> {
    let id = match name {
        "verifier" => uscribe_verifier::ID,
        "single_val_consumer" => uscribe_single_val_consumer::ID,
        "single_val_router" => uscribe_single_val_router::ID,
        _ => return None,
    };
    Some(id.to_string())
}

/// A string field of a `[[program]]` entry.
fn entry_field(entry: &toml::Value, key: &str) -> Result<String> {
    entry
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("no `{key}` on a [[program]] in manifest.toml"))
}

/// A string field of the `[toolchain]` table.
fn toolchain_field(table: &toml::Value, key: &str) -> Result<String> {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("no `toolchain.{key}` in manifest.toml"))
}

/// Runs `program` and gives back everything it printed.
///
/// Both streams come back joined, because a tool reports its version on
/// whichever of the two it prefers.
fn version_output(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running `{program}` (is it on PATH?)"))?;
    if !out.status.success() {
        bail!("`{program}` failed while checking its version");
    }
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// Fails unless `printed` carries `expected` as a whole word.
///
/// A leading `v` is ignored, because some tools print one.
fn require_version(tool: &str, printed: &str, expected: &str) -> Result<()> {
    if printed
        .split_whitespace()
        .any(|word| word.trim_start_matches('v') == expected)
    {
        Ok(())
    } else {
        bail!("{tool} is `{}`, expected {expected}", printed.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_prefixed_version_tokens() {
        require_version("platform-tools", "platform-tools v1.54\n", "1.54").unwrap();
    }

    #[test]
    fn rejects_different_version() {
        assert!(require_version("agave", "solana-cli 3.1.14", "4.1.1").is_err());
    }

    #[test]
    fn repo_setup_agrees() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        load(repo).unwrap();
    }

    #[test]
    fn declared_id_knows_every_program() {
        assert!(declared_id("verifier").is_some());
        assert_eq!(declared_id("not a program"), None);
    }
}
