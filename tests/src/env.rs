//! The chain a test runs against, and the instruction builders that drive it.

use anchor_lang::prelude::Pubkey;
use anchor_lang::{AnchorDeserialize, InstructionData, ToAccountMetas};
use litesvm::LiteSVM;
use solana_loader_v3_interface::state::UpgradeableLoaderState;
use solana_sdk::account::Account;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk::transaction::Transaction;
use solana_sdk_ids::{bpf_loader_upgradeable, system_program};

use uscribe_single_val_consumer as consumer;
use uscribe_single_val_router as router;
use uscribe_verifier::VerifierConfig;

use crate::TxResult;

/// Enough lamports that no actor ever runs out.
const AIRDROP: u64 = 100_000_000_000;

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

/// Points the account meta at `key` to `other` instead, so a test can hand an
/// instruction an account it must refuse.
///
/// Panics if the instruction carries no `key`.
#[track_caller]
pub fn swap(ix: &mut Instruction, key: Pubkey, other: Pubkey) {
    let meta = ix
        .accounts
        .iter_mut()
        .find(|m| m.pubkey == key)
        .expect("instruction carries no such account");
    meta.pubkey = other;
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
    /// The verifier owner, who controls the validator set and `bar`.
    pub verifier_owner: Keypair,
    /// The router factory owner, who sets a live router's consumer.
    pub router_owner: Keypair,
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

        let env = Self {
            svm,
            payer,
            verifier_owner: Keypair::new(),
            router_owner: Keypair::new(),
            outsider: Keypair::new(),
        };
        env.funded()
    }

    /// Airdrops to every actor.
    fn funded(mut self) -> Self {
        for key in [
            self.payer.pubkey(),
            self.verifier_owner.pubkey(),
            self.router_owner.pubkey(),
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

    /// Returns the data of `key`, which must exist.
    pub fn account_data(&self, key: &Pubkey) -> Vec<u8> {
        self.svm.get_account(key).expect("no such account").data
    }

    /// Returns the Anchor account at `key`, read past its discriminator.
    fn fetch<T: AnchorDeserialize>(&self, key: &Pubkey) -> T {
        T::deserialize(&mut &self.account_data(key)[8..]).unwrap()
    }

    //--------------------------------------------------------------------------
    // Verifier Functions

    /// Returns the verifier config, read off its zero-copy layout.
    pub fn verifier_config(&self) -> VerifierConfig {
        let data = self.account_data(&VerifierConfig::find_pda().0);
        *bytemuck::from_bytes(&data[8..])
    }

    /// Returns the `init` instruction.
    pub fn init_verifier_ix(&self, owner: Pubkey, bar: u8, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_verifier::ID,
            accounts: uscribe_verifier::accounts::Init {
                config: VerifierConfig::find_pda().0,
                payer,
                program: uscribe_verifier::ID,
                program_data: program_data_address(&uscribe_verifier::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_verifier::instruction::Init { owner, bar }.data(),
        }
    }

    /// Initializes the verifier config, paid for by the payer.
    pub fn init_verifier(&mut self, owner: Pubkey, bar: u8) -> TxResult {
        let ix = self.init_verifier_ix(owner, bar, self.payer.pubkey());
        self.send(ix, &[])
    }

    //--------------------------------------------------------------------------
    // Consumer Functions

    /// Returns the consumer factory.
    pub fn consumer_factory(&self) -> consumer::Factory {
        self.fetch(&consumer::Factory::find_pda().0)
    }

    /// Returns the `init_factory` instruction.
    pub fn init_consumer_factory_ix(&self, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: consumer::ID,
            accounts: consumer::accounts::InitFactory {
                factory: consumer::Factory::find_pda().0,
                verifier_program: uscribe_verifier::ID,
                verifier_config: VerifierConfig::find_pda().0,
                router_program: router::ID,
                payer,
                program: consumer::ID,
                program_data: program_data_address(&consumer::ID),
                verifier_program_data: program_data_address(&uscribe_verifier::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: consumer::instruction::InitFactory {}.data(),
        }
    }

    /// Initializes the consumer factory, paid for by the payer.
    pub fn init_consumer_factory(&mut self) -> TxResult {
        let ix = self.init_consumer_factory_ix(self.payer.pubkey());
        self.send(ix, &[])
    }

    //--------------------------------------------------------------------------
    // Router Functions

    /// Returns the router factory.
    pub fn router_factory(&self) -> router::Factory {
        self.fetch(&router::Factory::find_pda().0)
    }

    /// Returns the `init_factory` instruction.
    pub fn init_router_factory_ix(&self, owner: Pubkey, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: router::ID,
            accounts: router::accounts::InitFactory {
                factory: router::Factory::find_pda().0,
                payer,
                program: router::ID,
                program_data: program_data_address(&router::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: router::instruction::InitFactory { owner }.data(),
        }
    }

    /// Initializes the router factory, paid for by the payer.
    pub fn init_router_factory(&mut self, owner: Pubkey) -> TxResult {
        let ix = self.init_router_factory_ix(owner, self.payer.pubkey());
        self.send(ix, &[])
    }
}
