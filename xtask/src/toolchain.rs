use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};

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

fn field(table: &toml::Value, key: &str) -> Result<String> {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("no `toolchain.{key}` in verify/manifest.toml"))
}

/// Loads the expected toolchain using the manifest in `verify/manifest.toml``.
pub fn load(repo: &Path) -> Result<Toolchain> {
    let path = repo.join("verify/manifest.toml");
    let raw =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let doc: toml::Value = raw.parse().context("parsing verify/manifest.toml")?;
    let table = doc
        .get("toolchain")
        .context("no [toolchain] in verify/manifest.toml")?;
    Ok(Toolchain {
        rust: field(table, "rust")?,
        agave: field(table, "agave")?,
        build_sbf: field(table, "build_sbf")?,
        platform_tools: field(table, "platform_tools")?,
        anchor: field(table, "anchor")?,
        sbpf_arch: field(table, "sbpf_arch")?,
        image: field(table, "image")?,
    })
}

fn command_output(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running `{program}` (is it on PATH?)"))?;
    if !output.status.success() {
        bail!("`{program}` failed while checking its version");
    }
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

fn require_version(tool: &str, output: &str, expected: &str) -> Result<()> {
    if output
        .split_whitespace()
        .any(|word| word.trim_start_matches('v') == expected)
    {
        Ok(())
    } else {
        bail!(
            "{tool} version mismatch: expected {expected}, got `{}`",
            output.trim()
        )
    }
}

pub fn validate_declarations(repo: &Path) -> Result<Toolchain> {
    let expected = load(repo)?;

    let rust: toml::Value = std::fs::read_to_string(repo.join("rust-toolchain.toml"))?
        .parse()
        .context("parsing rust-toolchain.toml")?;
    let rust_channel = rust
        .get("toolchain")
        .and_then(|v| v.get("channel"))
        .and_then(toml::Value::as_str)
        .context("no toolchain.channel in rust-toolchain.toml")?;
    if rust_channel != expected.rust {
        bail!(
            "rust-toolchain.toml pins {rust_channel}, verify/manifest.toml pins {}",
            expected.rust
        );
    }

    let anchor: toml::Value = std::fs::read_to_string(repo.join("Anchor.toml"))?
        .parse()
        .context("parsing Anchor.toml")?;
    let declared = anchor
        .get("toolchain")
        .context("no [toolchain] in Anchor.toml")?;
    for (key, wanted) in [
        ("anchor_version", expected.anchor.as_str()),
        ("solana_version", expected.agave.as_str()),
    ] {
        let found = declared
            .get(key)
            .and_then(toml::Value::as_str)
            .with_context(|| format!("no toolchain.{key} in Anchor.toml"))?;
        if found != wanted {
            bail!("Anchor.toml {key} is {found}, expected {wanted}");
        }
    }

    let dockerfile = std::fs::read_to_string(repo.join("verify/Dockerfile"))?;
    let rust_prefix = format!(
        "FROM --platform=linux/amd64 docker.io/library/rust:{}-slim-bookworm@sha256:",
        expected.rust
    );
    if !dockerfile
        .lines()
        .any(|line| line.starts_with(&rust_prefix))
    {
        bail!(
            "verify/Dockerfile does not exactly pin Rust {} for Linux amd64",
            expected.rust
        );
    }
    let agave_arg = format!("ARG AGAVE_VERSION={}", expected.agave);
    if !dockerfile.lines().any(|line| line == agave_arg) {
        bail!(
            "verify/Dockerfile does not exactly pin Agave {}",
            expected.agave
        );
    }
    Ok(expected)
}

pub fn check_host(repo: &Path, require_sbf: bool, require_anchor: bool) -> Result<Toolchain> {
    let expected = validate_declarations(repo)?;
    require_version(
        "rustc",
        &command_output("rustc", &["--version"])?,
        &expected.rust,
    )?;
    require_version(
        "solana",
        &command_output("solana", &["--version"])?,
        &expected.agave,
    )?;

    if require_sbf {
        let sbf = command_output("cargo", &["build-sbf", "--version"])?;
        require_version("cargo build-sbf", &sbf, &expected.build_sbf)?;
        require_version("platform-tools", &sbf, &expected.platform_tools)?;
    }
    if require_anchor {
        require_version(
            "anchor",
            &command_output("anchor", &["--version"])?,
            &expected.anchor,
        )?;
    }
    Ok(expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_prefixed_version_tokens() {
        require_version("platform-tools", "platform-tools v1.54\n", "1.54").unwrap();
    }

    #[test]
    fn rejects_a_different_version() {
        assert!(require_version("agave", "solana-cli 3.1.14", "4.1.1").is_err());
    }
}
