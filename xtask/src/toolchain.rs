//! The toolchain pinned in `verify/manifest.toml`.
//!
//! Four files declare versions, and a repeatable build needs them to agree.
//! [`Toolchain::check_repo_setup`] is what holds them together.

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

/// The toolchain pinned in `verify/manifest.toml`.
///
/// Fails if:
/// * The manifest is missing or unreadable
/// * It has no `[toolchain]`, or a field of it is missing
pub fn load(repo: &Path) -> Result<Toolchain> {
    let path = repo.join("verify/manifest.toml");
    let raw =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let doc: toml::Value = raw.parse().context("parsing verify/manifest.toml")?;
    let table = doc
        .get("toolchain")
        .context("no [toolchain] in verify/manifest.toml")?;
    Ok(Toolchain {
        rust: toolchain_field(table, "rust")?,
        agave: toolchain_field(table, "agave")?,
        build_sbf: toolchain_field(table, "build_sbf")?,
        platform_tools: toolchain_field(table, "platform_tools")?,
        anchor: toolchain_field(table, "anchor")?,
        sbpf_arch: toolchain_field(table, "sbpf_arch")?,
        image: toolchain_field(table, "image")?,
    })
}

impl Toolchain {
    /// Fails unless every file in the repository that pins a version pins
    /// the same one.
    ///
    /// Fails if:
    /// * `rust-toolchain.toml` pins another Rust
    /// * `Anchor.toml` pins another Anchor or Agave
    /// * `verify/Dockerfile` does not pin Rust and Agave exactly
    pub fn check_repo_setup(&self, repo: &Path) -> Result<()> {
        self.check_rust_toolchain(repo)?;
        self.check_anchor_toml(repo)?;
        self.check_dockerfile(repo)
    }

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
        load(repo).unwrap().check_repo_setup(repo).unwrap();
    }
}
