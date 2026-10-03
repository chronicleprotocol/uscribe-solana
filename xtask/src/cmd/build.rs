//! `cargo xtask build`

use std::path::Path;

use anyhow::Result;

use crate::programs::{self, Program};
use crate::toolchain::{self, Tool};

/// Builds every program, then reports what it made.
///
/// Fails if:
/// * The repository or this machine is not set up for the pinned toolchain
/// * A program fails to build
pub fn run(repo: &Path) -> Result<()> {
    let toolchain = toolchain::load(repo)?;
    toolchain.check_repo_setup(repo)?;
    toolchain.check_machine_setup(&[Tool::Rust, Tool::Agave, Tool::Sbf])?;

    let mut built = Vec::new();
    for program in programs::all(repo)? {
        program.build(repo, &toolchain)?;
        let size = std::fs::metadata(program.artifact(repo))?.len();
        built.push((program, size));
    }

    println!();
    table(&built);
    Ok(())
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
