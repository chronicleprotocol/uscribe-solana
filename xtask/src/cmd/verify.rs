//! Shows that the code in this repository makes the bytes we say it makes.
//!
//! The check builds each program in a fixed image, then compares the hash of
//! the result with the hash in `verify/manifest.toml`. It does not read the
//! chain. A build on any machine with Docker gives the same answer.
//!
//! A hash is the SHA-256 of the ELF, with the trailing zeroes removed. That
//! is the value other Solana tools report, thus the numbers are comparable.

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

use super::ok;
use crate::dev;

#[derive(ClapArgs)]
pub struct Args {
    /// One program from the manifest. The default is all of them.
    #[arg(long)]
    pub program: Option<String>,
    /// Also fetch and build third-party programs such as Squads.
    #[arg(long)]
    pub include_externals: bool,
}

/// A program in this repository.
pub struct Program {
    pub name: String,
    pub krate: String,
    pub artifact: String,
    pub id: String,
    pub hash: String,
}

/// A program somebody else wrote, which this system depends on. Its image
/// clones the source at `rev`, thus this repository holds none of it.
pub struct External {
    pub name: String,
    pub rev: String,
    pub dockerfile: String,
    pub artifact: String,
    pub hash: String,
}

pub struct Manifest {
    pub image: String,
    pub arch: String,
    pub programs: Vec<Program>,
    pub externals: Vec<External>,
}

fn field(v: &toml::Value, k: &str) -> Result<String> {
    Ok(v.get(k)
        .and_then(|x| x.as_str())
        .with_context(|| format!("no `{k}` in verify/manifest.toml"))?
        .to_string())
}

fn load_manifest(repo: &Path) -> Result<Manifest> {
    let path = repo.join("verify/manifest.toml");
    let raw =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let doc: toml::Value = raw.parse()?;
    let toolchain = crate::toolchain::load(repo)?;

    let mut programs = vec![];
    for p in doc
        .get("program")
        .and_then(|p| p.as_array())
        .context("no [[program]] in the manifest")?
    {
        programs.push(Program {
            name: field(p, "name")?,
            krate: field(p, "crate")?,
            artifact: field(p, "artifact")?,
            id: field(p, "id")?,
            hash: field(p, "hash").unwrap_or_default(),
        });
    }

    let empty = vec![];
    let mut externals = vec![];
    for e in doc
        .get("external")
        .and_then(|e| e.as_array())
        .unwrap_or(&empty)
    {
        externals.push(External {
            name: field(e, "name")?,
            rev: field(e, "rev")?,
            dockerfile: field(e, "dockerfile")?,
            artifact: field(e, "artifact")?,
            hash: field(e, "hash").unwrap_or_default(),
        });
    }

    Ok(Manifest {
        image: toolchain.image,
        arch: toolchain.sbpf_arch,
        programs,
        externals,
    })
}

/// The SHA-256 of an ELF, with the trailing zeroes removed.
fn hash_elf(bytes: &[u8]) -> String {
    let end = bytes.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    let mut h = Sha256::new();
    h.update(&bytes[..end]);
    format!("{:x}", h.finalize())
}

/// The caller's user and group. A container runs as root, thus it must give
/// what it writes back.
fn uid() -> u32 {
    unsafe { libc_getuid() }
}
fn gid() -> u32 {
    unsafe { libc_getgid() }
}
extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
    #[link_name = "getgid"]
    fn libc_getgid() -> u32;
}

fn docker(repo: &Path, args: &[&str], what: &str) -> Result<()> {
    let status = Command::new("docker")
        .current_dir(repo)
        .args(args)
        .status()
        .context("running `docker`. Is it on PATH and running?")?;
    if !status.success() {
        bail!("{what} failed with {status}");
    }
    Ok(())
}

/// Builds every program of this repository in the fixed image.
fn build_programs(repo: &Path, m: &Manifest) -> Result<()> {
    dev::step(&format!("building the image {}", m.image));
    docker(
        repo,
        &[
            "build",
            "--platform",
            "linux/amd64",
            "-f",
            "verify/Dockerfile",
            "-t",
            &m.image,
            ".",
        ],
        "the image build",
    )?;

    for p in &m.programs {
        dev::step(&format!("building {} in the image", p.name));
        // The build writes to `target/verify`, not `target/deploy`. Thus it
        // leaves the artifacts of `cargo xtask build` alone, and the two
        // toolchains do not share a cargo cache.
        let script = format!(
            "cd /build/{} && CARGO_TARGET_DIR=/build/target/verify/cargo \
             cargo build-sbf --arch {} --sbf-out-dir /build/target/verify/deploy -- --locked \
             && chown -R {}:{} /build/target/verify",
            p.krate,
            m.arch,
            uid(),
            gid()
        );
        let mount = format!("{}:/build", repo.display());
        docker(
            repo,
            &[
                "run",
                "--rm",
                "--platform",
                "linux/amd64",
                "-v",
                &mount,
                &m.image,
                "sh",
                "-c",
                &script,
            ],
            &format!("the build of {}", p.name),
        )?;
    }
    Ok(())
}

/// Builds one external program in its own image, and returns its bytes.
fn build_external(repo: &Path, e: &External) -> Result<Vec<u8>> {
    let tag = format!(
        "uscribe-verify-{}:{}",
        e.name.replace('_', "-"),
        &e.rev[..8]
    );
    dev::step(&format!("building the image {tag}"));
    docker(
        repo,
        &[
            "build",
            "--platform",
            "linux/amd64",
            "-f",
            &e.dockerfile,
            "-t",
            &tag,
            "verify",
        ],
        &format!("the image for {}", e.name),
    )?;

    let out = repo.join("target/verify/deploy");
    std::fs::create_dir_all(&out)?;
    let mount = format!("{}:/out", out.display());
    let script = format!(
        "cp target/deploy/{} /out/ && chown -R {}:{} /out",
        e.artifact,
        uid(),
        gid()
    );
    docker(
        repo,
        &[
            "run",
            "--rm",
            "--platform",
            "linux/amd64",
            "-v",
            &mount,
            &tag,
            "sh",
            "-c",
            &script,
        ],
        &format!("the copy of {}", e.artifact),
    )?;

    let path = out.join(&e.artifact);
    std::fs::read(&path).with_context(|| format!("reading {}", path.display()))
}

/// Compares one hash with the manifest, and says what it found.
fn compare(built: &str, expected: &str, failures: &mut usize) {
    println!("  built     {built}");
    if expected.is_empty() {
        println!("  ✗ the manifest holds no hash for this program");
        *failures += 1;
    } else if built == expected {
        ok("it matches the manifest");
    } else {
        println!("  ✗ the manifest says {expected}");
        *failures += 1;
    }
}

pub fn run(repo: &Path, args: Args) -> Result<()> {
    crate::toolchain::validate_declarations(repo)?;
    let mut m = load_manifest(repo)?;
    if let Some(only) = &args.program {
        m.programs.retain(|p| &p.name == only);
        m.externals.retain(|e| &e.name == only);
        if m.programs.is_empty() && m.externals.is_empty() {
            bail!("no program named {only} in verify/manifest.toml");
        }
    } else if !args.include_externals {
        m.externals.clear();
    }

    let mut failures = 0;

    if !m.programs.is_empty() {
        build_programs(repo, &m)?;

        // The id in the manifest must be the id the code declares. A rename
        // or a new keypair can move one and not the other.
        let declared = super::Programs::declared();
        for p in &m.programs {
            println!("\n{} ({})", p.name, p.id);
            let expected = match p.name.as_str() {
                "verifier" => Some(declared.verifier),
                "single_val_consumer" => Some(declared.consumer),
                "single_val_router" => Some(declared.router),
                _ => None,
            };
            if let Some(expected) = expected {
                if expected.to_string() != p.id {
                    println!("  ✗ the code declares {expected}");
                    failures += 1;
                }
            }

            let so = repo.join("target/verify/deploy").join(&p.artifact);
            let bytes = std::fs::read(&so).with_context(|| format!("reading {}", so.display()))?;
            compare(&hash_elf(&bytes), &p.hash, &mut failures);
        }
    }

    for e in &m.externals {
        println!("\n{} (at {})", e.name, &e.rev[..12]);
        let bytes = build_external(repo, e)?;
        compare(&hash_elf(&bytes), &e.hash, &mut failures);
    }

    println!();
    if failures > 0 {
        bail!("{failures} check(s) failed");
    }
    ok("every program makes the bytes the manifest records");
    Ok(())
}
