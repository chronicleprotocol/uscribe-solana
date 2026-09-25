use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use solana_sdk::signature::{Keypair, Signer};

/// The `e_flags` byte (ELF offset 48) that marks SBPF v3 .
const SBPF_V3: u8 = 0x03;

/// The deployable programs, in dependency-free build order.
const PROGRAMS: [(&str, &str); 3] = [
    ("programs/verifier", "verifier"),
    (
        "programs/uscribes/single_val/consumer",
        "uscribe_single_val_consumer",
    ),
    (
        "programs/uscribes/single_val/router",
        "uscribe_single_val_router",
    ),
];

/// Test-only programs: every crate under `tests/` whose `[lib]` builds a
/// `cdylib`. They go to `target/deploy` too, for the LiteSVM suite, but they
/// are not deployed, verified, or given an IDL. A new fixture program needs
/// no entry here.
fn test_programs(repo: &Path) -> Result<Vec<(String, String)>> {
    let mut out = vec![];
    for entry in std::fs::read_dir(repo.join("tests"))? {
        let dir = entry?.path();
        let manifest = dir.join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let doc: toml::Value = std::fs::read_to_string(&manifest)?
            .parse()
            .with_context(|| format!("parsing {}", manifest.display()))?;
        let Some(lib) = doc.get("lib") else { continue };
        let is_program = lib
            .get("crate-type")
            .and_then(|t| t.as_array())
            .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("cdylib")));
        let Some(name) = lib.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        if is_program {
            let rel = dir.strip_prefix(repo).unwrap_or(&dir).display().to_string();
            out.push((rel, name.to_string()));
        }
    }
    out.sort();
    Ok(out)
}

const SQUADS_PROGRAM: &str = "SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf";
/// Squads' program-config account, cloned alongside the program itself.
const SQUADS_PROGRAM_CONFIG: &str = "BSTq9w3kZwNwpBXJEvTZz2G9ZTNyKBvoSeXMvwb4cNZr";
const MAINNET: &str = "https://api.mainnet-beta.solana.com";

/// Builds each program on its own.
pub fn build(repo: &Path) -> Result<()> {
    let toolchain = crate::toolchain::check_host(repo, true, false)?;
    let out = repo.join("target/deploy");
    let cargo_target = repo.join("target/sbf").join(format!(
        "agave-{}-build-sbf-{}-platform-{}-{}",
        toolchain.agave, toolchain.build_sbf, toolchain.platform_tools, toolchain.sbpf_arch
    ));
    std::fs::create_dir_all(&out)?;

    let fixtures = test_programs(repo)?;
    let all = PROGRAMS
        .iter()
        .map(|(d, n)| (d.to_string(), n.to_string()))
        .chain(fixtures);
    for (dir, name) in all {
        let (dir, name) = (dir.as_str(), name.as_str());
        step(&format!("building {dir}"));
        build_one(repo, dir, &out, &cargo_target, &toolchain.sbpf_arch)?;

        let so = out.join(format!("{name}.so"));
        if e_flags(&so)? != SBPF_V3 {
            step(&format!(
                "{name}.so is not SBPF v3 — clearing its isolated cache"
            ));
            let _ = std::fs::remove_dir_all(&cargo_target);
            let _ = std::fs::remove_file(&so);
            build_one(repo, dir, &out, &cargo_target, &toolchain.sbpf_arch)?;
            if e_flags(&so)? != SBPF_V3 {
                bail!("{} is still not SBPF v3", so.display());
            }
        }
    }

    step("sizes");
    for (_, name) in PROGRAMS {
        let so = out.join(format!("{name}.so"));
        println!(
            "   {:>9} bytes  {}",
            std::fs::metadata(&so)?.len(),
            so.display()
        );
    }
    Ok(())
}

fn build_one(repo: &Path, dir: &str, out: &Path, cargo_target: &Path, arch: &str) -> Result<()> {
    run(Command::new("cargo")
        .current_dir(repo.join(dir))
        .env("CARGO_BUILD_JOBS", "2")
        .env("CARGO_TARGET_DIR", cargo_target)
        .args(["build-sbf", "--arch", arch, "--sbf-out-dir"])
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

/// Builds the programs, then runs the suite against those same artifacts.
pub fn test(repo: &Path, skip_build: bool) -> Result<()> {
    if !skip_build {
        build(repo)?;
    }
    step("running the test suite");
    run(Command::new("cargo").args(["test", "--workspace"]))
}

pub fn idl(repo: &Path) -> Result<()> {
    crate::toolchain::check_host(repo, false, true)?;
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
fn e2e_defaults(skip_multisig: bool) -> crate::cmd::e2e::Args {
    #[derive(clap::Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: crate::cmd::e2e::Args,
    }
    let args = if skip_multisig {
        vec!["e2e", "--skip-multisig"]
    } else {
        vec!["e2e"]
    };
    <Wrapper as clap::Parser>::parse_from(args).args
}

/// Kills the validator on the way out, however we leave.
struct Validator {
    child: Child,
}

impl Validator {
    /// `Some(status)` if the process has already exited.
    fn exited(&mut self) -> Result<Option<std::process::ExitStatus>> {
        Ok(self.child.try_wait()?)
    }
}

impl Drop for Validator {
    fn drop(&mut self) {
        step("stopping validator");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn e2e(
    repo: &Path,
    skip_build: bool,
    with_squads: bool,
    requested_rpc_port: Option<u16>,
) -> Result<()> {
    if !skip_build {
        build(repo)?;
        idl(repo)?;
    } else {
        crate::toolchain::check_host(repo, false, false)?;
    }

    let (rpc_port, faucet_port, gossip_port) = available_validator_ports(requested_rpc_port)?;
    let rpc_url = format!("http://127.0.0.1:{rpc_port}");
    let state = repo
        .join("target/localnet")
        .join(std::process::id().to_string());
    let ledger = state.join("ledger");
    let log_path = state.join("validator.log");
    std::fs::create_dir_all(&state)?;

    let deployer = Keypair::new();

    let message = if with_squads {
        "starting local validator (cloning Squads v4 from mainnet)"
    } else {
        "starting deterministic local validator"
    };
    step(message);
    let log = std::fs::File::create(&log_path)?;
    let programs = crate::cmd::Programs::declared();
    let authority = deployer.pubkey().to_string();
    let mut command = Command::new("solana-test-validator");
    command
        .args(["--reset", "--ledger"])
        .arg(&ledger)
        .args(["--rpc-port", &rpc_port.to_string()])
        .args(["--faucet-port", &faucet_port.to_string()])
        .args(["--gossip-port", &gossip_port.to_string()])
        .args(["--upgradeable-program", &programs.verifier.to_string()])
        .arg(repo.join("target/deploy/verifier.so"))
        .arg(&authority)
        .args(["--upgradeable-program", &programs.consumer.to_string()])
        .arg(repo.join("target/deploy/uscribe_single_val_consumer.so"))
        .arg(&authority)
        .args(["--upgradeable-program", &programs.router.to_string()])
        .arg(repo.join("target/deploy/uscribe_single_val_router.so"))
        .arg(&authority);
    if with_squads {
        command
            .args(["--url", MAINNET])
            .args(["--clone-upgradeable-program", SQUADS_PROGRAM])
            .args(["--clone", SQUADS_PROGRAM_CONFIG]);
    }
    let mut validator = Validator {
        child: command
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()
            .context("spawning solana-test-validator (is it on PATH?)")?,
    };

    wait_for_rpc(&rpc_url, &log_path, &mut validator)?;

    step("funding deployer");
    let rpc = crate::rpc::Rpc::new(&rpc_url);
    retry(Duration::from_secs(30), || {
        rpc.airdrop(&deployer.pubkey(), 5000.0)
    })?;

    step("programs loaded at their declared ids");

    step("running end-to-end");
    let result = crate::cmd::e2e::run(&rpc, &deployer, e2e_defaults(!with_squads));

    drop(validator);
    result
}

/// Waits for *our* validator's RPC.
fn wait_for_rpc(rpc_url: &str, log_path: &Path, validator: &mut Validator) -> Result<()> {
    step("waiting for RPC");
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(status) = validator.exited()? {
            let log = std::fs::read_to_string(log_path).unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(10).collect();
            bail!(
                "the validator exited immediately ({status}) — is another one still \
                 running? Last log lines:\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
        }
        if crate::rpc::Rpc::new(rpc_url).client.get_version().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let log = std::fs::read_to_string(log_path).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(20).collect();
    bail!(
        "validator RPC never came up. Last log lines:\n{}",
        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
    )
}

/// The RPC, faucet and gossip ports to run on.
///
/// Gossip is here because `solana-test-validator` defaults it to 8000 and
/// panics when that is taken. A developer machine often has something there
/// already, and the failure reads as "the validator exited immediately",
/// which does not name the port. Choosing one keeps the run self-contained.
fn available_validator_ports(requested_rpc_port: Option<u16>) -> Result<(u16, u16, u16)> {
    for _ in 0..100 {
        let rpc = match requested_rpc_port {
            Some(port) => TcpListener::bind(("127.0.0.1", port))
                .with_context(|| format!("RPC port {port} is unavailable"))?,
            None => TcpListener::bind(("127.0.0.1", 0))?,
        };
        let rpc_port = rpc.local_addr()?.port();
        let Some(websocket_port) = rpc_port.checked_add(1) else {
            bail!("RPC port {rpc_port} leaves no port for its websocket");
        };
        let Ok(_websocket) = TcpListener::bind(("127.0.0.1", websocket_port)) else {
            if requested_rpc_port.is_some() {
                bail!("RPC websocket port {websocket_port} is unavailable");
            }
            continue;
        };
        let faucet = TcpListener::bind(("127.0.0.1", 0))?;
        let faucet_port = faucet.local_addr()?.port();
        let gossip = TcpListener::bind(("127.0.0.1", 0))?;
        let gossip_port = gossip.local_addr()?.port();
        let taken = [rpc_port, websocket_port, faucet_port, gossip_port];
        if taken.iter().collect::<std::collections::HashSet<_>>().len() == taken.len() {
            return Ok((rpc_port, faucet_port, gossip_port));
        }
    }
    bail!("could not reserve local validator ports")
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

/// The variables `cargo run` puts in the environment. They go into a nested
/// build if they stay. Anchor's IDL build then reads a toolchain from them
/// and fails with `toolchain '{toolchain}' is not installed`.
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

pub fn step(msg: &str) {
    println!(">> {msg}");
}

/// The workspace root, found by walking up from this crate.
pub fn repo_root() -> Result<PathBuf> {
    Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| anyhow!("xtask must live one level below the workspace root"))?
        .to_path_buf())
}
