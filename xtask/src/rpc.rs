//! RPC helpers.

use anyhow::{anyhow, bail, Context, Result};
use solana_client::rpc_client::RpcClient;
use solana_commitment_config::CommitmentConfig;
use solana_compute_budget_interface::ComputeBudgetInstruction;
use solana_sdk::instruction::Instruction;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk::transaction::Transaction;

pub struct Rpc {
    pub client: RpcClient,
}

impl Rpc {
    pub fn new(url: &str) -> Self {
        Self {
            client: RpcClient::new_with_commitment(url.to_string(), CommitmentConfig::confirmed()),
        }
    }

    /// Sends `instructions` paid for and signed by `payer`, plus any extra
    /// signers, and waits for confirmation.
    pub fn send(
        &self,
        instructions: &[Instruction],
        payer: &Keypair,
        extra_signers: &[&Keypair],
    ) -> Result<()> {
        let mut signers: Vec<&Keypair> = vec![payer];
        signers.extend_from_slice(extra_signers);
        let blockhash = self.client.get_latest_blockhash()?;
        let tx = Transaction::new_signed_with_payer(
            instructions,
            Some(&payer.pubkey()),
            &signers,
            blockhash,
        );
        self.client
            .send_and_confirm_transaction(&tx)
            .map(|_| ())
            .map_err(|e| anyhow!("{e}"))
    }

    /// `send` with the compute limit raised to 1.4M, which is enough for most deployments.
    pub fn send_with_budget(
        &self,
        instructions: &[Instruction],
        payer: &Keypair,
        extra_signers: &[&Keypair],
    ) -> Result<()> {
        let mut all = vec![ComputeBudgetInstruction::set_compute_unit_limit(1_400_000)];
        all.extend_from_slice(instructions);
        self.send(&all, payer, extra_signers)
    }

    pub fn account_data(&self, key: &Pubkey) -> Result<Vec<u8>> {
        Ok(self
            .client
            .get_account(key)
            .with_context(|| format!("fetching account {key}"))?
            .data)
    }

    pub fn exists(&self, key: &Pubkey) -> bool {
        self.client.get_account(key).is_ok()
    }

    /// Airdrops `sol`, retrying while the faucet warms up.
    ///
    /// `solana-test-validator` serves RPC before its faucet is ready, so the
    /// first requests after startup can fail with a rate-limit error even on a
    /// brand-new local cluster.
    pub fn airdrop(&self, key: &Pubkey, sol: f64) -> Result<()> {
        let lamports = (sol * 1_000_000_000.0) as u64;
        let mut last = None;
        for attempt in 0..10 {
            match self.client.request_airdrop(key, lamports) {
                Ok(sig) => {
                    while !self.client.confirm_transaction(&sig)? {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    return Ok(());
                }
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(500 * (attempt + 1)));
                }
            }
        }
        Err(anyhow!(
            "airdrop to {key} failed after 10 attempts: {}",
            last.unwrap()
        ))
    }

    /// Deserializes an Anchor account, skipping its 8-byte discriminator.
    pub fn fetch<T: anchor_lang::AnchorDeserialize>(&self, key: &Pubkey) -> Result<T> {
        let data = self.account_data(key)?;
        if data.len() < 8 {
            bail!("account {key} is too small to be an Anchor account");
        }
        Ok(T::deserialize(&mut &data[8..])?)
    }
}

/// Loads a keypair from a Solana CLI JSON file.

/// Loads the deployer keypair and prints its public key.
///
/// The print is the cheap check that you are about to sign as who you think you
/// are. Check it before a step you cannot undo, such as `set-owner`.
pub fn resolve_signer(path: &str) -> Result<Keypair> {
    let signer = load_keypair(path)?;
    println!("  signer    {}", signer.pubkey());
    Ok(signer)
}

pub fn load_keypair(path: &str) -> Result<Keypair> {
    let raw = std::fs::read_to_string(path).with_context(|| format!("reading keypair {path}"))?;
    let bytes: Vec<u8> = serde_json::from_str(&raw)?;
    Keypair::try_from(&bytes[..]).map_err(|e| anyhow!("parsing keypair {path}: {e}"))
}

/// The default CLI wallet, `~/.config/solana/id.json` unless overridden.
pub fn default_keypair_path() -> String {
    std::env::var("DEPLOYER_KEYPAIR").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/.config/solana/id.json")
    })
}

/// Reads a program's id from its deploy keypair in `target/deploy`.
pub fn program_id(name: &str) -> Result<Pubkey> {
    let path = format!("target/deploy/{name}-keypair.json");
    Ok(load_keypair(&path)?.pubkey())
}

/// Reads the id a program's source declares, straight from its
/// `declare_id!(...)` call. Unlike [`program_id`], this needs no build: the
/// text is right there in `krate/src/lib.rs`, checked out with everything
/// else.
pub fn declared_id(repo: &std::path::Path, krate: &str) -> Result<Pubkey> {
    let path = repo.join(krate).join("src/lib.rs");
    let src =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let needle = "declare_id!(\"";
    let start = src
        .find(needle)
        .with_context(|| format!("no `declare_id!` in {}", path.display()))?
        + needle.len();
    let end = src[start..]
        .find('"')
        .with_context(|| format!("malformed `declare_id!` in {}", path.display()))?
        + start;
    src[start..end]
        .parse()
        .with_context(|| format!("parsing the id in {}", path.display()))
}

/// A program's ProgramData address (holds its upgrade authority).
pub fn program_data_address(program: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &[program.as_ref()],
        &solana_sdk_ids::bpf_loader_upgradeable::ID,
    )
    .0
}

/// The current upgrade authority, if the program is still upgradeable.
pub fn upgrade_authority(rpc: &Rpc, program: &Pubkey) -> Result<Option<Pubkey>> {
    let data = rpc.account_data(&program_data_address(program))?;
    if data.len() < 45 || data[12] != 1 {
        return Ok(None);
    }
    Ok(Some(Pubkey::try_from(&data[13..45])?))
}
