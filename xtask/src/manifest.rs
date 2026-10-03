//! `verify/manifest.toml`, which pins the toolchain and names what we ship.
//!
//! Several files repeat these versions and ids, and a repeatable build needs
//! every one of them to agree. [`Manifest::check_repo_setup`] is what holds
//! them together.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

/// A tool the host runs a command with.
#[derive(Clone, Copy, Debug)]
pub enum Tool {
    Rust,
    Agave,
    Sbf,
    Anchor,
}

/// What `verify/manifest.toml` holds.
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
    /// The directory holding its manifest, relative to the repository root.
    pub dir: PathBuf,
    /// The `.so` a build writes.
    pub artifact: String,
    /// The address it is deployed at.
    pub id: String,
}

/// The versions every build is pinned to.
#[derive(Debug)]
pub struct Toolchain {
    pub rust: String,
    pub agave: String,
    pub build_sbf: String,
    pub platform_tools: String,
    pub anchor: String,
    pub sbpf_arch: String,
    pub image: String,
}

/// Everything `verify/manifest.toml` holds, once the repository agrees with
/// it.
///
/// Fails if:
/// * The manifest is missing or unreadable
/// * A `[toolchain]` or `[[program]]` field is missing
/// * Any file in the repository repeats a version or an id differently
pub fn load(repo: &Path) -> Result<Manifest> {
    let path = repo.join("verify/manifest.toml");
    let raw =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let doc: toml::Value = raw.parse().context("parsing verify/manifest.toml")?;
    let table = doc
        .get("toolchain")
        .context("no [toolchain] in verify/manifest.toml")?;
    let toolchain = Toolchain {
        rust: toolchain_field(table, "rust")?,
        agave: toolchain_field(table, "agave")?,
        build_sbf: toolchain_field(table, "build_sbf")?,
        platform_tools: toolchain_field(table, "platform_tools")?,
        anchor: toolchain_field(table, "anchor")?,
        sbpf_arch: toolchain_field(table, "sbpf_arch")?,
        image: toolchain_field(table, "image")?,
    };

    let entries = doc
        .get("program")
        .and_then(toml::Value::as_array)
        .context("no [[program]] in verify/manifest.toml")?;
    let programs = entries
        .iter()
        .map(|entry| {
            Ok(Entry {
                name: entry_field(entry, "name")?,
                dir: PathBuf::from(entry_field(entry, "crate")?),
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
    /// * `Anchor.toml` pins another Anchor or Agave
    /// * `verify/Dockerfile` does not pin Rust and Agave exactly
    /// * A program declares an id the manifest does not give it
    fn check_repo_setup(&self, repo: &Path) -> Result<()> {
        self.toolchain.check_rust_toolchain(repo)?;
        self.toolchain.check_anchor_toml(repo)?;
        self.toolchain.check_dockerfile(repo)?;
        self.check_declared_ids(repo)
    }

    /// Fails unless each program declares the manifest's id.
    ///
    /// The manifest is what `verify` and `deploy` read, so a program that
    /// declares something else would be verified under a different address.
    fn check_declared_ids(&self, repo: &Path) -> Result<()> {
        for entry in &self.programs {
            let source = repo.join(&entry.dir).join("src/lib.rs");
            let text = std::fs::read_to_string(&source)
                .with_context(|| format!("reading {}", source.display()))?;
            let declared = declared_id(&text)
                .with_context(|| format!("no declare_id! in {}", source.display()))?;
            if declared != entry.id {
                bail!(
                    "{} declares {declared}, verify/manifest.toml gives it {}",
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
                "rust-toolchain.toml pins {channel}, verify/manifest.toml pins {}",
                self.rust
            );
        }
        Ok(())
    }

    /// Fails unless `Anchor.toml` names the pinned Anchor and Agave.
    fn check_anchor_toml(&self, repo: &Path) -> Result<()> {
        let doc: toml::Value = std::fs::read_to_string(repo.join("Anchor.toml"))?
            .parse()
            .context("parsing Anchor.toml")?;
        let table = doc
            .get("toolchain")
            .context("no [toolchain] in Anchor.toml")?;
        for (key, wanted) in [
            ("anchor_version", self.anchor.as_str()),
            ("solana_version", self.agave.as_str()),
        ] {
            let found = table
                .get(key)
                .and_then(toml::Value::as_str)
                .with_context(|| format!("no toolchain.{key} in Anchor.toml"))?;
            if found != wanted {
                bail!("Anchor.toml {key} is {found}, expected {wanted}");
            }
        }
        Ok(())
    }

    /// Fails unless `verify/Dockerfile` pins the Rust image by digest and the
    /// Agave version as a literal.
    ///
    /// A repeatable build needs both exact, so a tag that moves cannot change
    /// what a release was built from.
    fn check_dockerfile(&self, repo: &Path) -> Result<()> {
        let dockerfile = std::fs::read_to_string(repo.join("verify/Dockerfile"))?;
        let rust_image = format!(
            "FROM --platform=linux/amd64 docker.io/library/rust:{}-slim-bookworm@sha256:",
            self.rust
        );
        if !dockerfile.lines().any(|l| l.starts_with(&rust_image)) {
            bail!(
                "verify/Dockerfile does not exactly pin Rust {} for Linux amd64",
                self.rust
            );
        }
        let agave_arg = format!("ARG AGAVE_VERSION={}", self.agave);
        if !dockerfile.lines().any(|l| l == agave_arg) {
            bail!(
                "verify/Dockerfile does not exactly pin Agave {}",
                self.agave
            );
        }
        Ok(())
    }
}

/// The address a `declare_id!` names.
fn declared_id(source: &str) -> Option<&str> {
    let (_, rest) = source.split_once("declare_id!(\"")?;
    let (id, _) = rest.split_once('"')?;
    Some(id)
}

/// A string field of a `[[program]]` entry.
fn entry_field(entry: &toml::Value, key: &str) -> Result<String> {
    entry
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("no `{key}` on a [[program]] in verify/manifest.toml"))
}

/// A string field of the `[toolchain]` table.
fn toolchain_field(table: &toml::Value, key: &str) -> Result<String> {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("no `toolchain.{key}` in verify/manifest.toml"))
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
    fn declared_id_reads_the_macro() {
        assert_eq!(declared_id("declare_id!(\"abc\");"), Some("abc"));
        assert_eq!(declared_id("nothing here"), None);
    }
}
