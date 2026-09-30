//! Generates the expected build hashes of each of the programs in this repo.
//!
//! The check builds each program in a fixed image and prints the hash of the
//! result. A build on any machine with Docker gives the same bytes. With
//! `--twice` it builds again and requires the same hash. With `--against` it
//! reads the deployed program from a cluster and compares.
//!
//! A hash is the SHA-256 of the ELF, with the trailing zeroes removed. That
//! is the value other Solana tools report, thus the numbers are comparable.
//!
//! The repository records no hash of its own programs. A hash describes one
//! build, and the release that ships that build is where it lives, next to
//! the artifact. A third-party program is frozen, thus its hash stays in the
//! manifest.

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;
use sha2::{Digest, Sha256};
use solana_sdk::pubkey::Pubkey;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

use super::{ok, ok_line};
use crate::dev;
use crate::rpc::{program_data_address, Rpc};

#[derive(ClapArgs)]
pub struct Args {
    /// One program from the manifest. The default is all of them.
    #[arg(long)]
    pub program: Option<String>,
    /// Also fetch and build third-party programs such as Squads.
    #[arg(long)]
    pub include_externals: bool,
    /// Build a second time, and require the same bytes.
    #[arg(long)]
    pub twice: bool,
    /// Compare each build with the program deployed on this cluster.
    #[arg(long, value_name = "RPC_URL")]
    pub against: Option<String>,
    /// Write one `name id hash` line per program to this file.
    #[arg(long, value_name = "PATH")]
    pub hashes_out: Option<PathBuf>,
}

/// A program in this repository.
pub struct Program {
    pub name: String,
    pub krate: String,
    pub artifact: String,
    pub id: String,
}

/// A third-party program. Its image clones the source at `rev`.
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

/// The ELF in a ProgramData account: after the 45-byte header, padded with
/// zeroes to the account size.
fn programdata_elf(data: &[u8]) -> Result<&[u8]> {
    const HEADER: usize = 45;
    if data.len() <= HEADER {
        bail!("the ProgramData account holds no program");
    }
    Ok(&data[HEADER..])
}

/// The hash of the program deployed at `id`.
fn deployed_hash(rpc: &Rpc, id: &str) -> Result<String> {
    let program = Pubkey::from_str(id)?;
    let data = rpc.account_data(&program_data_address(&program))?;
    let elf = programdata_elf(&data)
        .map_err(|_| anyhow::anyhow!("the ProgramData account of {id} holds no program"))?;
    Ok(hash_elf(elf))
}

/// Judges one program: the number of failed checks, and the lines to print.
fn judge(
    built: &str,
    second: Option<&str>,
    deployed: Option<&Result<String>>,
) -> (usize, Vec<String>) {
    let mut failures = 0;
    let mut lines = vec![format!("  built     {built}")];
    match second {
        Some(second) if second == built => {
            lines.push(ok_line("the second build gave the same bytes"))
        }
        Some(second) => {
            lines.push(format!("  ✗ the second build gave {second}"));
            failures += 1;
        }
        None => {}
    }
    match deployed {
        Some(Ok(deployed)) if deployed == built => {
            lines.push(ok_line("it matches the program on the cluster"))
        }
        Some(Ok(deployed)) => {
            lines.push(format!("  ✗ the cluster holds {deployed}"));
            failures += 1;
        }
        Some(Err(e)) => {
            lines.push(format!("  ✗ the deployed program could not be read: {e}"));
            failures += 1;
        }
        None => {}
    }
    (failures, lines)
}

/// One `--hashes-out` line.
fn hash_line(name: &str, id: &str, hash: &str) -> String {
    format!("{name} {id} {hash}")
}

/// The caller's uid and gid, to chown what the root container writes.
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
        // `target/verify`, so the two toolchains share no cache with `cargo xtask build`.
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

/// The hash of each built program, in manifest order.
fn built_hashes(repo: &Path, m: &Manifest) -> Result<Vec<String>> {
    m.programs
        .iter()
        .map(|p| {
            let so = repo.join("target/verify/deploy").join(&p.artifact);
            let bytes = std::fs::read(&so).with_context(|| format!("reading {}", so.display()))?;
            Ok(hash_elf(&bytes))
        })
        .collect()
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

/// Compares an external's hash with the manifest, and says what it found.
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
    let mut lines = vec![];

    if !m.programs.is_empty() {
        build_programs(repo, &m)?;
        let first = built_hashes(repo, &m)?;
        let second = if args.twice {
            build_programs(repo, &m)?;
            Some(built_hashes(repo, &m)?)
        } else {
            None
        };
        let rpc = args.against.as_deref().map(Rpc::new);

        // The manifest id must match what the code declares.
        let declared = super::Programs::declared();
        for (i, p) in m.programs.iter().enumerate() {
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

            let built = &first[i];
            let deployed = rpc.as_ref().map(|rpc| deployed_hash(rpc, &p.id));
            let (failed, out) = judge(
                built,
                second.as_ref().map(|s| s[i].as_str()),
                deployed.as_ref(),
            );
            failures += failed;
            for line in out {
                println!("{line}");
            }
            lines.push(hash_line(&p.name, &p.id, built));
        }
    }

    for e in &m.externals {
        println!("\n{} (at {})", e.name, &e.rev[..12]);
        let bytes = build_external(repo, e)?;
        compare(&hash_elf(&bytes), &e.hash, &mut failures);
    }

    if let Some(path) = &args.hashes_out {
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
    }

    println!();
    if failures > 0 {
        bail!("{failures} check(s) failed");
    }
    ok(match (args.against.is_some(), args.twice) {
        (true, _) => "every program matches the program on the cluster",
        (false, true) => "every program builds to the same bytes twice",
        (false, false) => "every program built. The hashes are above",
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha256(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    #[test]
    fn hash_elf_strips_trailing_zeros() {
        assert_eq!(hash_elf(b"elf\0\0\0"), sha256(b"elf"));
    }

    #[test]
    fn hash_elf_of_all_zeros_is_the_empty_hash() {
        assert_eq!(hash_elf(&[0; 16]), sha256(b""));
    }

    #[test]
    fn hash_elf_leaves_an_unpadded_elf_alone() {
        assert_eq!(hash_elf(b"elf\x01"), sha256(b"elf\x01"));
    }

    #[test]
    fn programdata_elf_skips_the_header() {
        let mut data = vec![7u8; 45];
        data.extend_from_slice(b"elf");
        assert_eq!(programdata_elf(&data).unwrap(), b"elf");
    }

    #[test]
    fn programdata_elf_fails_on_a_short_account() {
        assert!(programdata_elf(&[0; 45]).is_err());
        assert!(programdata_elf(&[]).is_err());
    }

    #[test]
    fn judge_a_build_alone() {
        let (failures, lines) = judge("aa", None, None);
        assert_eq!(failures, 0);
        assert_eq!(lines, ["  built     aa"]);
    }

    #[test]
    fn judge_twice_matching() {
        let (failures, lines) = judge("aa", Some("aa"), None);
        assert_eq!(failures, 0);
        assert_eq!(lines[1], ok_line("the second build gave the same bytes"));
    }

    #[test]
    fn judge_twice_differing() {
        let (failures, lines) = judge("aa", Some("bb"), None);
        assert_eq!(failures, 1);
        assert_eq!(lines[1], "  ✗ the second build gave bb");
    }

    #[test]
    fn judge_against_matching() {
        let (failures, lines) = judge("aa", None, Some(&Ok("aa".into())));
        assert_eq!(failures, 0);
        assert_eq!(lines[1], ok_line("it matches the program on the cluster"));
    }

    #[test]
    fn judge_against_differing() {
        let (failures, lines) = judge("aa", None, Some(&Ok("bb".into())));
        assert_eq!(failures, 1);
        assert_eq!(lines[1], "  ✗ the cluster holds bb");
    }

    #[test]
    fn judge_against_unreadable() {
        let err = Err(anyhow::anyhow!("no such account"));
        let (failures, lines) = judge("aa", Some("bb"), Some(&err));
        assert_eq!(failures, 2);
        assert_eq!(
            lines[2],
            "  ✗ the deployed program could not be read: no such account"
        );
    }

    #[test]
    fn hash_line_is_name_id_hash() {
        assert_eq!(hash_line("verifier", "GGSy", "aa"), "verifier GGSy aa");
    }

    #[test]
    fn load_manifest_ids_match_the_declared_ids() {
        let m = load_manifest(&dev::repo_root().unwrap()).unwrap();
        let declared = super::super::Programs::declared();
        let ids: Vec<String> = m.programs.iter().map(|p| p.id.clone()).collect();
        assert_eq!(
            ids,
            [
                declared.verifier.to_string(),
                declared.consumer.to_string(),
                declared.router.to_string()
            ]
        );
    }
}
