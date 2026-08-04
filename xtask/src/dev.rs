use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use clap::ValueEnum;

/// The deployable programs, in dependency-free build order.
const PROGRAMS: [(&str, &str); 3] = [
    ("programs/verifier", "verifier"),
    ("programs/consumers/val", "uscribe_val_consumer"),
    ("programs/consumers/val/router", "uscribe_val_router"),
];

const SQUADS_PROGRAM: &str = "SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf";
/// Squads' program-config account, cloned alongside the program itself.
const SQUADS_PROGRAM_CONFIG: &str = "BSTq9w3kZwNwpBXJEvTZz2G9ZTNyKBvoSeXMvwb4cNZr";
const MAINNET: &str = "https://api.mainnet-beta.solana.com";
const LOCAL_RPC: &str = "http://127.0.0.1:8899";

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum)]
pub enum Arch {
    /// What current validators accept.
    V3,
    /// What LiteSVM 0.13 loads.
    V0,
}

impl Arch {
    pub fn flag(self) -> &'static str {
        match self {
            Arch::V3 => "v3",
            Arch::V0 => "v0",
        }
    }

    /// The value of the ELF `e_flags` byte at offset 48.
    fn e_flags(self) -> u8 {
        match self {
            Arch::V3 => 0x03,
            Arch::V0 => 0x00,
        }
    }

    fn out_dir(self) -> &'static str {
        match self {
            Arch::V3 => "target/deploy",
            Arch::V0 => "target/litesvm-deploy",
        }
    }
}


/// Builds each program on its own.
///
/// Separate invocations keep peak memory bounded — `lto = "fat"` with
/// `codegen-units = 1` across three programs at once exhausts RAM on modest
/// machines — and stop Cargo feature unification from ever stripping a
/// program's entrypoint.
pub fn build(repo: &Path, arch: Arch) -> Result<()> {
    let out = repo.join(arch.out_dir());
    std::fs::create_dir_all(&out)?;

    for (dir, name) in PROGRAMS {
        step(&format!("building {dir} (arch {})", arch.flag()));
        build_one(repo, dir, arch, &out)?;

        // `cargo build-sbf` keeps per-arch caches but hardlinks the artifact
        // to whichever built last, so a stray default-arch build can leave the
        // wrong ELF in place and a cache-hit rebuild will happily relink it.
        let so = out.join(format!("{name}.so"));
        if e_flags(&so)? != arch.e_flags() {
            step(&format!("{name}.so is not SBPF {} — forcing a rebuild", arch.flag()));
            filetime_touch(&repo.join(dir).join("src/lib.rs"))?;
            build_one(repo, dir, arch, &out)?;
            if e_flags(&so)? != arch.e_flags() {
                bail!("{} is still not SBPF {}", so.display(), arch.flag());
            }
        }
    }

    step("sizes");
    for (_, name) in PROGRAMS {
        let so = out.join(format!("{name}.so"));
        println!("   {:>9} bytes  {}", std::fs::metadata(&so)?.len(), so.display());
    }
    Ok(())
}

fn build_one(repo: &Path, dir: &str, arch: Arch, out: &Path) -> Result<()> {
    run(Command::new("cargo")
        .current_dir(repo.join(dir))
        // Bound parallelism for the same memory reason as building separately.
        .env("CARGO_BUILD_JOBS", "2")
        .args(["build-sbf", "--arch", arch.flag(), "--sbf-out-dir"])
        .arg(out))
}

/// Reads the ELF `e_flags` byte that records which SBPF version was emitted.
fn e_flags(so: &Path) -> Result<u8> {
    let mut f = std::fs::File::open(so).with_context(|| format!("opening {}", so.display()))?;
    f.seek(SeekFrom::Start(48))?;
    let mut byte = [0u8; 1];
    f.read_exact(&mut byte)?;
    Ok(byte[0])
}

/// Bumps mtime so the next `build-sbf` cannot hit its cache.
fn filetime_touch(path: &Path) -> Result<()> {
    let content = std::fs::read(path)?;
    std::fs::write(path, content).with_context(|| format!("touching {}", path.display()))
}

/// Builds the v0 artifacts the LiteSVM suite loads, then runs everything.
pub fn test(repo: &Path, skip_build: bool) -> Result<()> {
    if !skip_build {
        build(repo, Arch::V0)?;
    }
    step("running the test suite");
    run(Command::new("cargo").args(["test", "--workspace"]))
}

pub fn idl(repo: &Path) -> Result<()> {
    let out = repo.join("target/idl");
    std::fs::create_dir_all(&out)?;
    for (_, name) in PROGRAMS {
        step(&format!("idl: {name}"));
        run(Command::new("anchor").args([
            "idl",
            "build",
            "-p",
            name,
            "--skip-lint",
            "-o",
            out.join(format!("{name}.json")).to_str().unwrap(),
        ]))?;
    }
    Ok(())
}

/// The e2e arguments clap would produce with no flags. `e2e::Args` derives
/// `clap::Args`, so it is flattened into a throwaway `Parser` rather than
/// having its defaults restated here.
fn e2e_defaults() -> crate::cmd::e2e::Args {
    #[derive(clap::Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: crate::cmd::e2e::Args,
    }
    <Wrapper as clap::Parser>::parse_from(["e2e"]).args
}

/// Kills the validator on the way out, however we leave.
struct Validator {
    child: Child,
}

impl Drop for Validator {
    fn drop(&mut self) {
        step("stopping validator");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn localnet(repo: &Path, skip_build: bool) -> Result<()> {
    if !skip_build {
        build(repo, Arch::V3)?;
        idl(repo)?;
    }

    step("starting local validator (cloning Squads v4 from mainnet)");
    let ledger = repo.join(".test-ledger");
    let _ = std::fs::remove_dir_all(&ledger);
    let log = std::fs::File::create(repo.join(".test-ledger.log"))?;
    let validator = Validator {
        child: Command::new("solana-test-validator")
            .args(["--reset", "--ledger"])
            .arg(&ledger)
            .args(["--url", MAINNET])
            .args(["--clone-upgradeable-program", SQUADS_PROGRAM])
            .args(["--clone", SQUADS_PROGRAM_CONFIG])
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()
            .context("spawning solana-test-validator (is it on PATH?)")?,
    };

    run(Command::new("solana").args(["config", "set", "--url", LOCAL_RPC]))?;
    wait_for_rpc(repo)?;

    // The faucet lags the RPC endpoint, so this can need a moment even though
    // `cluster-version` already answers.
    step("funding deployer");
    retry(Duration::from_secs(30), || {
        run(Command::new("solana").args(["airdrop", "5000"]))
    })?;

    step("deploying programs");
    for (_, name) in PROGRAMS {
        println!("   {name}");
        run(Command::new("solana")
            .args(["program", "deploy"])
            .arg(repo.join(format!("target/deploy/{name}.so")))
            .arg("--program-id")
            .arg(repo.join(format!("target/deploy/{name}-keypair.json"))))?;
    }

    step("running end-to-end");
    // In-process: the same code path `cargo xtask e2e` runs against any cluster.
    let rpc = crate::rpc::Rpc::new(LOCAL_RPC);
    let payer = crate::rpc::load_keypair(&crate::rpc::default_keypair_path())?;
    let result = crate::cmd::e2e::run(&rpc, &payer, e2e_defaults());

    drop(validator);
    result
}

fn wait_for_rpc(repo: &Path) -> Result<()> {
    step("waiting for RPC");
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if Command::new("solana")
            .arg("cluster-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let log = std::fs::read_to_string(repo.join(".test-ledger.log")).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(20).collect();
    bail!(
        "validator RPC never came up. Last log lines:\n{}",
        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
    )
}

fn retry(within: Duration, mut f: impl FnMut() -> Result<()>) -> Result<()> {
    let deadline = Instant::now() + within;
    let mut last = None;
    while Instant::now() < deadline {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("timed out")))
}

/// Variables `cargo run` injects into our environment. Left in place they
/// leak into nested builds — Anchor's IDL build resolves a toolchain through
/// them and fails with `toolchain '{toolchain}' is not installed`.
const INHERITED_CARGO_VARS: [&str; 6] = [
    "RUSTUP_TOOLCHAIN",
    "RUSTC",
    "RUSTDOC",
    "RUSTC_WRAPPER",
    "CARGO",
    "CARGO_MAKEFLAGS",
];

fn run(cmd: &mut Command) -> Result<()> {
    for var in INHERITED_CARGO_VARS {
        cmd.env_remove(var);
    }
    let status = cmd
        .status()
        .with_context(|| format!("running {:?}", cmd.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        bail!("{:?} failed with {status}", cmd.get_program())
    }
}

fn step(msg: &str) {
    println!(">> {msg}");
}

/// The workspace root, found by walking up from this crate.
pub fn repo_root() -> Result<PathBuf> {
    Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| anyhow!("xtask must live one level below the workspace root"))?
        .to_path_buf())
}
