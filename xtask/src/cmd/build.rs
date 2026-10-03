//! `cargo xtask build`

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::process::{self, step};
use crate::programs::{self, Program};
use crate::toolchain::{self, Tool};

/// The `e_flags` byte (ELF offset 48) that marks SBPF v3.
const SBPF_V3: u8 = 0x03;

pub fn run(repo: &Path) -> Result<()> {
    let toolchain = toolchain::load(repo)?;
    toolchain.check_repo_setup(repo)?;
    toolchain.check_machine_setup(&[Tool::Rust, Tool::Agave, Tool::Sbf])?;

    let out = repo.join("target/deploy");
    std::fs::create_dir_all(&out)?;
    let cargo_target = repo.join("target/sbf").join(format!(
        "agave-{}-build-sbf-{}-platform-{}-{}",
        toolchain.agave, toolchain.build_sbf, toolchain.platform_tools, toolchain.sbpf_arch
    ));

    let programs = programs::all(repo)?;
    let mut sizes = Vec::with_capacity(programs.len());
    for program in &programs {
        step(&format!("building {}", program.dir.display()));
        build_one(repo, program, &out, &cargo_target, &toolchain.sbpf_arch)?;

        let so = out.join(format!("{}.so", program.lib));
        let flags = e_flags(&so)?;
        if flags != SBPF_V3 {
            bail!("{} is SBPF v{flags}, expected v{SBPF_V3}", so.display());
        }
        sizes.push(std::fs::metadata(&so)?.len());
    }

    println!();
    table(&programs, &sizes);
    Ok(())
}

fn build_one(
    repo: &Path,
    program: &Program,
    out: &Path,
    cargo_target: &Path,
    arch: &str,
) -> Result<()> {
    process::run(
        Command::new("cargo")
            .current_dir(repo.join(&program.dir))
            .env("CARGO_BUILD_JOBS", "2")
            .env("CARGO_TARGET_DIR", cargo_target)
            .args(["build-sbf", "--arch", arch, "--sbf-out-dir"])
            .arg(out),
    )
}

fn e_flags(so: &Path) -> Result<u8> {
    let mut file = std::fs::File::open(so).with_context(|| format!("opening {}", so.display()))?;
    file.seek(SeekFrom::Start(48))?;
    let mut byte = [0u8; 1];
    file.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn table(programs: &[Program], sizes: &[u64]) {
    let rows: Vec<[String; 4]> = programs
        .iter()
        .zip(sizes)
        .map(|(p, size)| {
            [
                p.dir.display().to_string(),
                p.lib.clone(),
                if p.deployed { "deployment" } else { "test" }.to_string(),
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
