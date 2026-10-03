//! `cargo xtask build`

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::process;
use crate::programs::{self, Program};
use crate::toolchain::{self, Tool, Toolchain};

/// The ELF `e_flags` value that marks SBPF v3.
const SBPF_V3: u32 = 3;

/// The `e_flags` field sits at this offset of an ELF64 header.
const E_FLAGS_OFFSET: usize = 48;

/// Builds every program into `target/deploy`, then reports what it made.
///
/// Fails if:
/// * The repository or this machine is not set up for the pinned toolchain
/// * A program builds to anything but SBPF v3
pub fn run(repo: &Path) -> Result<()> {
    let toolchain = toolchain::load(repo)?;
    toolchain.check_repo_setup(repo)?;
    toolchain.check_machine_setup(&[Tool::Rust, Tool::Agave, Tool::Sbf])?;

    let out = repo.join("target/deploy");
    std::fs::create_dir_all(&out)?;

    let mut built = Vec::new();
    for program in programs::all(repo)? {
        build(repo, &program, &out, &toolchain)?;

        let so = out.join(format!("{}.so", program.lib));
        let flags = e_flags(&so)?;
        if flags != SBPF_V3 {
            bail!("{} is SBPF v{flags}, expected v{SBPF_V3}", so.display());
        }
        let size = std::fs::metadata(&so)?.len();
        built.push((program, size));
    }

    println!();
    table(&built);
    Ok(())
}

/// Builds one program into `out`.
fn build(repo: &Path, program: &Program, out: &Path, toolchain: &Toolchain) -> Result<()> {
    process::run(
        Command::new("cargo")
            .current_dir(repo.join(&program.dir))
            .env("CARGO_BUILD_JOBS", "2")
            .env("CARGO_TARGET_DIR", sbf_target_dir(repo, toolchain))
            .args(["build-sbf", "--arch", &toolchain.sbpf_arch, "--sbf-out-dir"])
            .arg(out),
        &format!("building {}", program.dir.display()),
    )
}

/// Where `cargo build-sbf` keeps its intermediates.
///
/// The pinned versions are in the path, so artifacts of one toolchain are
/// never handed to another.
fn sbf_target_dir(repo: &Path, toolchain: &Toolchain) -> PathBuf {
    repo.join("target/sbf").join(format!(
        "agave-{}-build-sbf-{}-platform-{}-{}",
        toolchain.agave, toolchain.build_sbf, toolchain.platform_tools, toolchain.sbpf_arch
    ))
}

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

/// Prints what was built, one row per program.
fn table(built: &[(Program, u64)]) {
    let rows: Vec<[String; 4]> = built
        .iter()
        .map(|(p, size)| {
            [
                p.dir.display().to_string(),
                p.lib.clone(),
                if p.onchain { "onchain" } else { "test" }.to_string(),
                size.to_string(),
            ]
        })
        .collect();

    let head = ["program", "lib", "kind", "bytes"];
    let width = |i: usize| {
        rows.iter()
            .map(|row| row[i].len())
            .chain([head[i].len()])
            .max()
            .unwrap_or_default()
    };
    let (a, b, c, d) = (width(0), width(1), width(2), width(3));

    println!(
        "  {:<a$}  {:<b$}  {:<c$}  {:>d$}",
        head[0], head[1], head[2], head[3]
    );
    println!(
        "  {}  {}  {}  {}",
        "-".repeat(a),
        "-".repeat(b),
        "-".repeat(c),
        "-".repeat(d)
    );
    for row in &rows {
        println!(
            "  {:<a$}  {:<b$}  {:<c$}  {:>d$}",
            row[0], row[1], row[2], row[3]
        );
    }
}
