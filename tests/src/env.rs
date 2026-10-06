//! The chain a test runs against.
//!
//! [`Env`] holds the installed programs, the actors, and chain configuration.
//! It allows to send instructions, load accounts, and install additional
//! programs.

use anchor_lang::prelude::{Clock, Pubkey};
use anchor_lang::AnchorDeserialize;
use litesvm::LiteSVM;
use solana_loader_v3_interface::state::UpgradeableLoaderState;
use solana_sdk::account::Account;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk::transaction::Transaction;
use solana_sdk_ids::bpf_loader_upgradeable;

use crate::TxResult;

/// Enough lamports that no actor ever runs out.
const AIRDROP: u64 = 100_000_000_000;

/// Initial chain's clock used in [`Env::new`].
pub const AGE_INITIAL: i64 = 1_000_000;
/// Initial chain's slot used in [`Env::new`].
pub const SLOT_INITIAL: u64 = 1_000;

//------------------------------------------------------------------------------
// Program Installation

/// The loader-v3 program data account of `program_id`.
pub fn program_data_address(program_id: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[program_id.as_ref()], &bpf_loader_upgradeable::ID).0
}

/// The compiled program `name`, as `cargo xtask build` left it.
fn so_bytes(name: &str) -> Vec<u8> {
    let path = format!("{}/../target/deploy/{name}.so", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("missing {path} ({e}), run `cargo xtask build` first"))
}

/// Installs `so` at `program_id` as a loader-v3 program with `authority` as its
/// upgrade authority, so the upgrade-authority constraints see real state.
fn install_upgradeable(svm: &mut LiteSVM, program_id: Pubkey, so: &[u8], authority: Pubkey) {
    // The program data first, because writing the program account triggers the
    // ELF load.
    let program_data = program_data_address(&program_id);
    let mut data = bincode::serialize(&UpgradeableLoaderState::ProgramData {
        slot: 0,
        // Anchor's `Pubkey` and the loader's are two types over the same bytes.
        upgrade_authority_address: Some(authority.to_bytes().into()),
    })
    .unwrap();
    data.resize(UpgradeableLoaderState::size_of_programdata_metadata(), 0);
    data.extend_from_slice(so);
    set_account(svm, program_data, data, bpf_loader_upgradeable::ID, false);

    let program = bincode::serialize(&UpgradeableLoaderState::Program {
        programdata_address: program_data.to_bytes().into(),
    })
    .unwrap();
    set_account(svm, program_id, program, bpf_loader_upgradeable::ID, true);
}

/// Writes a rent-exempt account.
fn set_account(svm: &mut LiteSVM, key: Pubkey, data: Vec<u8>, owner: Pubkey, executable: bool) {
    let lamports = svm.minimum_balance_for_rent_exemption(data.len());
    svm.set_account(
        key,
        Account {
            lamports,
            data,
            owner,
            executable,
            rent_epoch: 0,
        },
    )
    .unwrap();
}

//------------------------------------------------------------------------------
// Environment

/// A chain with the three programs installed and every actor funded. Nothing
/// is initialized.
pub struct Env {
    /// The chain itself, for the cases the builders below do not cover.
    pub svm: LiteSVM,
    /// Pays and signs every transaction, and holds each program's upgrade
    /// authority.
    pub payer: Keypair,
    /// The verifier authority, who controls the validator set and `bar`.
    pub verifier_authority: Keypair,
    /// The router factory authority, who sets a live router's consumer.
    pub router_authority: Keypair,
    /// An actor with no role at all.
    pub outsider: Keypair,
}

impl Default for Env {
    fn default() -> Self {
        Self::new()
    }
}

impl Env {
    /// A fresh chain, ready for the first instruction. One upgrade authority,
    /// the payer, holds all three programs.
    pub fn new() -> Self {
        let mut svm = LiteSVM::new();
        let payer = Keypair::new();

        for (id, name) in [
            (uscribe_verifier::ID, "uscribe_verifier"),
            (
                uscribe_single_val_consumer::ID,
                "uscribe_single_val_consumer",
            ),
            (uscribe_single_val_router::ID, "uscribe_single_val_router"),
        ] {
            install_upgradeable(&mut svm, id, &so_bytes(name), payer.pubkey());
        }

        let mut env = Self {
            svm,
            payer,
            verifier_authority: Keypair::new(),
            router_authority: Keypair::new(),
            outsider: Keypair::new(),
        };
        env.set_clock(AGE_INITIAL, SLOT_INITIAL);
        env.funded()
    }

    /// The chain's clock.
    pub fn clock(&self) -> Clock {
        self.svm.get_sysvar::<Clock>()
    }

    /// Moves the chain's clock.
    pub fn set_clock(&mut self, unix_timestamp: i64, slot: u64) {
        let clock = Clock {
            unix_timestamp,
            slot,
            ..self.clock()
        };
        self.svm.set_sysvar(&clock);
    }

    /// Airdrops to every actor.
    fn funded(mut self) -> Self {
        for key in [
            self.payer.pubkey(),
            self.verifier_authority.pubkey(),
            self.router_authority.pubkey(),
            self.outsider.pubkey(),
        ] {
            self.svm.airdrop(&key, AIRDROP).unwrap();
        }
        self
    }

    /// Sends `ix` in its own transaction. The payer always pays and signs, and
    /// `signers` sign on top.
    pub fn send(&mut self, ix: Instruction, signers: &[&Keypair]) -> TxResult {
        let mut all = vec![&self.payer];
        all.extend_from_slice(signers);
        let tx = Transaction::new_signed_with_payer(
            &[ix],
            Some(&self.payer.pubkey()),
            &all,
            self.svm.latest_blockhash(),
        );
        let res = self.svm.send_transaction(tx);
        // A fresh blockhash per send, so an identical retry is not deduplicated.
        self.svm.expire_blockhash();
        res
    }

    /// Installs a program at `program_id`, under `authority`.
    pub fn install(&mut self, program_id: Pubkey, name: &str, authority: Pubkey) {
        install_upgradeable(&mut self.svm, program_id, &so_bytes(name), authority);
    }

    /// Returns the data of `key`, which must exist.
    pub fn account_data(&self, key: &Pubkey) -> Vec<u8> {
        self.svm.get_account(key).expect("no such account").data
    }

    /// Returns the Anchor account at `key`, read past its discriminator.
    ///
    /// This reads Borsh, so it takes an `#[account]` type. A `zero_copy` one
    /// carries no Borsh and needs [`Env::load`].
    pub fn fetch<T: AnchorDeserialize>(&self, key: &Pubkey) -> T {
        T::deserialize(&mut &self.account_data(key)[8..]).unwrap()
    }

    /// Returns the `zero_copy` Anchor account at `key`, read past its
    /// discriminator.
    ///
    /// `VerifierConfig` is the only one of these, its validator array being
    /// too large to read off the stack. Everything else takes [`Env::fetch`].
    pub fn load<T: bytemuck::AnyBitPattern>(&self, key: &Pubkey) -> T {
        *bytemuck::from_bytes(&self.account_data(key)[8..])
    }
}
