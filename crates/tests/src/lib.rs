//! The LiteSVM test harness.
//!
//! # Test Naming Convention
//!
//! A name starts with the instruction it drives. Thus `grep poke_` finds each
//! test of `poke`, and a reader of a failure knows the instruction at once.
//!
//! | Form | Use |
//! |---|---|
//! | `<instruction>` | Happy path. |
//! | `<instruction>_<case>` | Additional happy paths. |
//! | `<instruction>_fails_if_<reason>` | A path that must fail. |
//! | `<instruction>_is_<role>_gated` | Only one role can call it. |
//! | `<instruction>_emits_<event>` | Event emission checks. |
//! | `prop_<instruction>_<claim>` | A property test over generated input. |
//!
//! Write `<reason>` as the condition, not as the error name. `_fails_if_bar_is_zero`
//! rather than `_fails_if_invalid_bar`.
//!
//! A `prop_` name states the claim the generator ranges over, and it holds for
//! every value the strategy makes. Do not write `any_` or `always_` into it.
//! Where the claim is a failure, the `_fails_if_` form still applies.
//!
//! # Harness Actions
//!
//! The harness loads the compiled programs. Run `cargo xtask test` first. It also
//! makes their upgradeable-loader accounts, so the upgrade-authority
//! constraints hold. It then gives EVM-style ECDSA signing and instruction
//! builders.

use anchor_lang::prelude::Pubkey;
use anchor_lang::{AnchorDeserialize, Discriminator, InstructionData, ToAccountMetas};
use base64::Engine;
use k256::ecdsa::{RecoveryId, SigningKey};
use litesvm::types::{FailedTransactionMetadata, TransactionMetadata};
use litesvm::LiteSVM;
use solana_compute_budget_interface::ComputeBudgetInstruction;
use solana_loader_v3_interface::state::UpgradeableLoaderState;
use solana_program::keccak;
use solana_sdk::account::Account;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk::transaction::Transaction;
use solana_sdk_ids::bpf_loader_upgradeable;
use solana_sdk_ids::system_program;

use verifier::crypto::Signature;

pub type TxResult = Result<TransactionMetadata, FailedTransactionMetadata>;

pub const BAR: u8 = 1;
pub const E18: u128 = 1_000_000_000_000_000_000;

//------------------------------------------------------------------------------
// ECDSA validators (EVM-style)

pub struct Validator {
    pub sk: SigningKey,
    /// 20-byte EVM-style address: `keccak256(pubkey)[12..]`.
    pub addr: [u8; 20],
}

fn address_of(sk: &SigningKey) -> [u8; 20] {
    let pubkey = sk.verifying_key().to_encoded_point(false);
    let hash = keccak::hash(&pubkey.as_bytes()[1..]).to_bytes();
    hash[12..].try_into().unwrap()
}

fn random_validator() -> Validator {
    let sk = SigningKey::random(&mut k256::elliptic_curve::rand_core::OsRng);
    let addr = address_of(&sk);
    Validator { sk, addr }
}

/// `count` validators with a different `addr[0]`. That byte is the slot.
pub fn gen_validators(count: usize) -> Vec<Validator> {
    let mut out: Vec<Validator> = vec![];
    while out.len() < count {
        let v = random_validator();
        if out.iter().all(|o| o.addr[0] != v.addr[0]) {
            out.push(v);
        }
    }
    out
}

/// A validator in the same slot as `target`.
pub fn colliding_validator(target: &Validator) -> Validator {
    loop {
        let v = random_validator();
        if v.addr[0] == target.addr[0] && v.addr != target.addr {
            return v;
        }
    }
}

impl Validator {
    /// Signs a 32-byte digest. The `s` is low and `v` is 27 or 28.
    pub fn sign(&self, digest: &[u8; 32]) -> Signature {
        let (mut sig, mut recid) = self.sk.sign_prehash_recoverable(digest).unwrap();
        if let Some(low) = sig.normalize_s() {
            sig = low;
            recid = RecoveryId::from_byte(recid.to_byte() ^ 1).unwrap();
        }
        Signature {
            v: 27 + recid.to_byte(),
            r: sig.r().to_bytes().into(),
            s: sig.s().to_bytes().into(),
        }
    }
}

//------------------------------------------------------------------------------
// Message Encoding (mirrors the EVM uScribe wire format)

pub fn wat_of(name: &str) -> [u8; 32] {
    keccak::hash(name.as_bytes()).to_bytes()
}

/// `abi.encode(PokeData { uint48 age, uint128 val })`. Two padded words.
pub fn encode_poke_data(age: u64, val: u128) -> Vec<u8> {
    let mut out = vec![0u8; 64];
    out[24..32].copy_from_slice(&age.to_be_bytes());
    out[48..64].copy_from_slice(&val.to_be_bytes());
    out
}

pub fn digest_of(wat: &[u8; 32], payload: &[u8], proof_uri: &str) -> [u8; 32] {
    // Note that chronicle signed message is tested in the same file it is defined.
    verifier::crypto::chronicle_signed_message(
        &verifier::crypto::SCHEME_ECDSA,
        wat,
        payload,
        proof_uri,
    )
}

//------------------------------------------------------------------------------
// PDAs

pub fn verifier_config() -> Pubkey {
    Pubkey::find_program_address(&[verifier::VerifierConfig::SEED], &verifier::ID).0
}

pub fn val_factory() -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_single_val_consumer::Factory::SEED],
        &uscribe_single_val_consumer::ID,
    )
    .0
}

pub fn consumer_pda(creator: &Pubkey, nonce: u64) -> Pubkey {
    Pubkey::find_program_address(
        &[
            uscribe_single_val_consumer::Consumer::SEED,
            creator.as_ref(),
            &nonce.to_le_bytes(),
        ],
        &uscribe_single_val_consumer::ID,
    )
    .0
}

pub fn router_factory() -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_single_val_router::Factory::SEED],
        &uscribe_single_val_router::ID,
    )
    .0
}

pub fn router_pda(creator: &Pubkey, nonce: u64) -> Pubkey {
    Pubkey::find_program_address(
        &[
            uscribe_single_val_router::Router::SEED,
            creator.as_ref(),
            &nonce.to_le_bytes(),
        ],
        &uscribe_single_val_router::ID,
    )
    .0
}

/// One scratch per `(payer, wat)`. A relayer uses it for each poke.
pub fn poke_scratch_pda(payer: &Pubkey, wat: &[u8; 32]) -> Pubkey {
    Pubkey::find_program_address(
        &[verifier::PokeScratch::SEED, payer.as_ref(), wat],
        &verifier::ID,
    )
    .0
}

/// The verifier's poke authority for these finalize arguments: the PDA
/// `["poke", poke_digest(args)]`.
pub fn poke_authority_pda(wat: &[u8; 32], payload: &[u8], proof_uri: &str) -> Pubkey {
    let args = consumer_interface::PokeArgs {
        wat: *wat,
        payload: payload.to_vec(),
        proof_uri: proof_uri.to_string(),
    };
    consumer_interface::expected_poke_authority(&verifier::ID, &args)
}

fn program_data_address(program_id: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[program_id.as_ref()], &bpf_loader_upgradeable::ID).0
}

/// The trailing accounts of a poke with a router: the router program, then
/// the router. It is empty when the consumer has no router.
fn router_metas(router: Option<Pubkey>) -> Vec<solana_sdk::instruction::AccountMeta> {
    match router {
        None => vec![],
        Some(router) => vec![
            solana_sdk::instruction::AccountMeta::new_readonly(
                uscribe_single_val_router::ID,
                false,
            ),
            solana_sdk::instruction::AccountMeta::new(router, false),
        ],
    }
}

//------------------------------------------------------------------------------
// Environment

/// A handle to a consumer. A test needs it to poke and to read.
pub struct Consumer {
    pub name: String,
    pub wat: [u8; 32],
    pub creator: Pubkey,
    pub nonce: u64,
    pub address: Pubkey,
    /// Bound at `create`. Every consumer has one.
    pub router: Pubkey,
}

pub struct Env {
    pub svm: LiteSVM,
    /// Fee payer and every program's upgrade authority.
    pub payer: Keypair,
    pub verifier_owner: Keypair,
    pub factory_owner: Keypair,
    /// A funded key with no role. Each authority test calls with it.
    pub outsider: Keypair,
    pub validators: Vec<Validator>,
    /// The age source for pokes. It only moves forward.
    age: u64,
    /// The salt source for mints. It only moves forward.
    nonce: u64,
}

/// Reads a program from `target/deploy`. These are the same SBPF v3 files
/// that go on chain. LiteSVM 0.13 loads v3. Thus the tests run the bytecode a
/// validator runs, and there is no second set of files.
fn so_bytes(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../target/deploy/{name}.so",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("missing {path} ({e}) — run `cargo xtask build` first"))
}

/// Puts `so` at `program_id` as a loader-v3 program. `authority` is its
/// upgrade authority. LiteSVM reads the ELF from the ProgramData account, as
/// the real loader does. Thus the upgrade-authority constraints see true
/// state.
fn install_upgradeable(svm: &mut LiteSVM, program_id: Pubkey, so: &[u8], authority: Pubkey) {
    // ProgramData comes first. A write to the program account starts the ELF
    // load, which follows `programdata_address`.
    let programdata_address = program_data_address(&program_id);
    let mut data = bincode::serialize(&UpgradeableLoaderState::ProgramData {
        slot: 0,
        // Anchor's `Pubkey` is `solana-address`. The loader interface uses
        // `solana-pubkey` 2.x. The 32 bytes are the same, the type is not.
        upgrade_authority_address: Some(authority.to_bytes().into()),
    })
    .unwrap();
    data.resize(UpgradeableLoaderState::size_of_programdata_metadata(), 0);
    data.extend_from_slice(so);
    svm.set_account(
        programdata_address,
        Account {
            lamports: svm.minimum_balance_for_rent_exemption(data.len()),
            data,
            owner: bpf_loader_upgradeable::ID,
            executable: false,
            rent_epoch: 0,
        },
    )
    .unwrap();

    let program_state = bincode::serialize(&UpgradeableLoaderState::Program {
        programdata_address: programdata_address.to_bytes().into(),
    })
    .unwrap();
    svm.set_account(
        program_id,
        Account {
            lamports: svm.minimum_balance_for_rent_exemption(program_state.len()),
            data: program_state,
            owner: bpf_loader_upgradeable::ID,
            executable: true,
            rent_epoch: 0,
        },
    )
    .unwrap();
}

impl Default for Env {
    fn default() -> Self {
        Self::new()
    }
}

impl Env {
    /// A new SVM. It holds the three programs, and each actor has funds. No
    /// program is started.
    pub fn new() -> Self {
        let mut svm = LiteSVM::new();
        let payer = Keypair::new();

        for (id, name) in [
            (verifier::ID, "verifier"),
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
            verifier_owner: Keypair::new(),
            factory_owner: Keypair::new(),
            outsider: Keypair::new(),
            validators: gen_validators(2),
            age: 1_000_000,
            nonce: 0,
        };
        env.fund_actors();
        env
    }

    /// Installs a test-only program from `target/deploy` at a fresh address,
    /// and returns the address.
    pub fn install_program(&mut self, name: &str) -> Pubkey {
        let id = Pubkey::new_unique();
        install_upgradeable(&mut self.svm, id, &so_bytes(name), self.payer.pubkey());
        id
    }

    /// `new()` + all three programs initialized + validators lifted.
    pub fn bootstrapped() -> Self {
        Self::bootstrapped_with(BAR, 2)
    }

    /// `bootstrapped()` at a chosen `bar`, with `validator_count` validators
    /// lifted. Each one holds a different slot, thus `lift` cannot collide.
    pub fn bootstrapped_with(bar: u8, validator_count: usize) -> Self {
        let mut env = Self::new();
        env.validators = gen_validators(validator_count);
        env.init_verifier(env.verifier_owner.pubkey(), bar).unwrap();
        env.init_val_factory(env.factory_owner.pubkey()).unwrap();
        env.init_router_factory(env.factory_owner.pubkey()).unwrap();
        let addrs: Vec<[u8; 20]> = env.validators.iter().map(|v| v.addr).collect();
        env.lift(&addrs).unwrap();
        env
    }

    fn fund_actors(&mut self) {
        let keys: Vec<Pubkey> = [
            &self.payer,
            &self.verifier_owner,
            &self.factory_owner,
            &self.outsider,
        ]
        .iter()
        .map(|k| k.pubkey())
        .collect();
        for key in keys {
            self.svm.airdrop(&key, 100_000_000_000).unwrap();
        }
    }

    pub fn next_age(&mut self) -> u64 {
        self.age += 10;
        self.age
    }

    /// Sends `ix` signed by `signers` (payer always pays and signs).
    pub fn send(&mut self, ix: Instruction, signers: &[&Keypair]) -> TxResult {
        self.send_ixs(&[ix], signers)
    }

    /// Sends `ix` with `payer` as the only signer. Use it for an instruction
    /// with no signer account, to show that anyone can call it.
    pub fn send_paid_by(&mut self, ix: Instruction, payer: &Keypair) -> TxResult {
        let tx = Transaction::new_signed_with_payer(
            &[ix],
            Some(&payer.pubkey()),
            &[payer],
            self.svm.latest_blockhash(),
        );
        let res = self.svm.send_transaction(tx);
        self.svm.expire_blockhash();
        res
    }

    /// Sends `ixs` as one transaction. The payer always pays and signs.
    fn send_ixs(&mut self, ixs: &[Instruction], signers: &[&Keypair]) -> TxResult {
        let mut all: Vec<&Keypair> = vec![&self.payer];
        all.extend_from_slice(signers);
        let tx = Transaction::new_signed_with_payer(
            ixs,
            Some(&self.payer.pubkey()),
            &all,
            self.svm.latest_blockhash(),
        );
        let res = self.svm.send_transaction(tx);
        // A fresh blockhash per send, so identical retries aren't deduplicated.
        self.svm.expire_blockhash();
        res
    }

    fn account_data(&self, key: &Pubkey) -> Vec<u8> {
        self.svm.get_account(key).expect("account missing").data
    }

    /// Deserializes an Anchor account (past its 8-byte discriminator).
    pub fn fetch<T: AnchorDeserialize>(&self, key: &Pubkey) -> T {
        T::deserialize(&mut &self.account_data(key)[8..]).unwrap()
    }

    //------------------------------------------------------------------------------
    // Verifier Instructions

    pub fn init_verifier_ix(&self, owner: Pubkey, bar: u8, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::Initialize {
                config: verifier_config(),
                payer,
                program: verifier::ID,
                program_data: program_data_address(&verifier::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: verifier::instruction::Initialize { owner, bar }.data(),
        }
    }

    pub fn init_verifier(&mut self, owner: Pubkey, bar: u8) -> TxResult {
        let ix = self.init_verifier_ix(owner, bar, self.payer.pubkey());
        self.send(ix, &[])
    }

    fn owner_gated(&mut self, authority: &Keypair, data: Vec<u8>) -> TxResult {
        let ix = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::OwnerOnly {
                config: verifier_config(),
                authority: authority.pubkey(),
            }
            .to_account_metas(None),
            data,
        };
        let a = authority.insecure_clone();
        self.send(ix, &[&a])
    }

    pub fn lift_as(&mut self, authority: &Keypair, validators: &[[u8; 20]]) -> TxResult {
        let data = verifier::instruction::Lift {
            validators: validators.to_vec(),
        }
        .data();
        self.owner_gated(authority, data)
    }

    pub fn lift(&mut self, validators: &[[u8; 20]]) -> TxResult {
        let owner = self.verifier_owner.insecure_clone();
        self.lift_as(&owner, validators)
    }

    pub fn drop_as(&mut self, authority: &Keypair, ids: Vec<u8>) -> TxResult {
        let data = verifier::instruction::Drop { ids }.data();
        self.owner_gated(authority, data)
    }

    pub fn set_bar_as(&mut self, authority: &Keypair, bar: u8) -> TxResult {
        let data = verifier::instruction::SetBar { bar }.data();
        self.owner_gated(authority, data)
    }

    pub fn set_bar(&mut self, bar: u8) -> TxResult {
        let owner = self.verifier_owner.insecure_clone();
        self.set_bar_as(&owner, bar)
    }

    pub fn set_verifier_owner_as(&mut self, authority: &Keypair, new_owner: Pubkey) -> TxResult {
        let data = verifier::instruction::SetOwner { new_owner }.data();
        self.owner_gated(authority, data)
    }

    /// The verifier config, deserialized off the zero-copy layout.
    pub fn verifier_cfg(&self) -> VerifierCfg {
        let data = self.account_data(&verifier_config());
        let body = &data[8..];
        let mut validators = [[0u8; 20]; 256];
        for (i, v) in validators.iter_mut().enumerate() {
            v.copy_from_slice(&body[i * 20..(i + 1) * 20]);
        }
        VerifierCfg {
            validators,
            owner: Pubkey::try_from(&body[5120..5152]).unwrap(),
            bar: body[5152],
        }
    }

    //------------------------------------------------------------------------------
    // Scratch Accumulation
    /// Opens a scratch owned by `opener` (the PDA is seeded by it).
    pub fn poke_open_as(&mut self, wat: [u8; 32], digest: [u8; 32], opener: &Keypair) -> TxResult {
        let ix = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeOpen {
                config: verifier_config(),
                scratch: poke_scratch_pda(&opener.pubkey(), &wat),
                payer: opener.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeOpen { wat, digest }.data(),
        };
        let o = opener.insecure_clone();
        self.send(ix, &[&o])
    }

    pub fn poke_open(&mut self, wat: [u8; 32], digest: [u8; 32]) -> TxResult {
        let payer = self.payer.insecure_clone();
        self.poke_open_as(wat, digest, &payer)
    }

    /// Accumulates a signature batch into `opener`'s scratch; bundles a
    /// compute-budget bump since each signature costs ~25k CU to verify.
    pub fn poke_accumulate_as(
        &mut self,
        wat: [u8; 32],
        sigs: Vec<Signature>,
        opener: &Keypair,
    ) -> TxResult {
        let cu = ComputeBudgetInstruction::set_compute_unit_limit(1_400_000);
        let ix = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeAccumulate {
                config: verifier_config(),
                scratch: poke_scratch_pda(&opener.pubkey(), &wat),
                payer: opener.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeAccumulate { sigs }.data(),
        };
        let o = opener.insecure_clone();
        self.send_ixs(&[cu, ix], &[&o])
    }

    pub fn poke_accumulate(&mut self, wat: [u8; 32], sigs: Vec<Signature>) -> TxResult {
        let payer = self.payer.insecure_clone();
        self.poke_accumulate_as(wat, sigs, &payer)
    }

    /// A read-only check. It passes when the scratch holds `bar` signers.
    pub fn poke_verify(&mut self, wat: [u8; 32], opener: &Pubkey) -> TxResult {
        let ix = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeVerify {
                config: verifier_config(),
                scratch: poke_scratch_pda(opener, &wat),
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeVerify {}.data(),
        };
        self.send(ix, &[])
    }

    pub fn poke_finalize_as(
        &mut self,
        consumer: Pubkey,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
        opener: &Keypair,
        router: Option<Pubkey>,
    ) -> TxResult {
        let mut accounts = verifier::accounts::PokeFinalize {
            config: verifier_config(),
            scratch: poke_scratch_pda(&opener.pubkey(), &wat),
            payer: opener.pubkey(),
            poke_authority: poke_authority_pda(&wat, &payload, &proof_uri),
            consumer_program: uscribe_single_val_consumer::ID,
            consumer,
        }
        .to_account_metas(None);
        accounts.extend(router_metas(router));
        let ix = Instruction {
            program_id: verifier::ID,
            accounts,
            data: verifier::instruction::PokeFinalize {
                wat,
                payload,
                proof_uri,
            }
            .data(),
        };
        let o = opener.insecure_clone();
        self.send(ix, &[&o])
    }

    /// Finalizes into `consumer`, carrying the router it is bound to.
    pub fn poke_finalize(
        &mut self,
        consumer: &Consumer,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
    ) -> TxResult {
        let payer = self.payer.insecure_clone();
        let router = Some(consumer.router);
        self.poke_finalize_as(consumer.address, wat, payload, proof_uri, &payer, router)
    }

    pub fn poke_close_as(&mut self, wat: [u8; 32], payer: &Keypair) -> TxResult {
        let ix = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeClose {
                scratch: poke_scratch_pda(&payer.pubkey(), &wat),
                payer: payer.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeClose {}.data(),
        };
        let p = payer.insecure_clone();
        self.send(ix, &[&p])
    }

    pub fn poke_close(&mut self, wat: [u8; 32]) -> TxResult {
        let payer = self.payer.insecure_clone();
        self.poke_close_as(wat, &payer)
    }

    //------------------------------------------------------------------------------
    // Val Consumer Instructions

    pub fn init_val_factory_ix(&self, owner: Pubkey, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_consumer::ID,
            accounts: uscribe_single_val_consumer::accounts::InitFactory {
                factory: val_factory(),
                verifier_program: verifier::ID,
                verifier_config: verifier_config(),
                router_program: uscribe_single_val_router::ID,
                payer,
                program: uscribe_single_val_consumer::ID,
                program_data: program_data_address(&uscribe_single_val_consumer::ID),
                verifier_program_data: program_data_address(&verifier::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_consumer::instruction::InitFactory { owner }.data(),
        }
    }

    pub fn init_val_factory(&mut self, owner: Pubkey) -> TxResult {
        let ix = self.init_val_factory_ix(owner, self.payer.pubkey());
        self.send(ix, &[])
    }

    /// Mints a consumer in the creator's address space at `nonce`, bound to
    /// `router`. The router must exist first.
    pub fn create_consumer_as(
        &mut self,
        creator: &Keypair,
        name: &str,
        nonce: u64,
        router: Pubkey,
    ) -> TxResult {
        let ix = Instruction {
            program_id: uscribe_single_val_consumer::ID,
            accounts: uscribe_single_val_consumer::accounts::Create {
                factory: val_factory(),
                child: consumer_pda(&creator.pubkey(), nonce),
                creator: creator.pubkey(),
                router,
                payer: creator.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_consumer::instruction::Create {
                name: name.to_string(),
                nonce,
            }
            .data(),
        };
        let c = creator.insecure_clone();
        self.send(ix, &[&c])
    }

    /// A whole oracle as the payer: a router, a consumer bound to it, and the
    /// router pointed back. This is the only way to get a working oracle.
    pub fn create_consumer(&mut self, name: &str) -> Consumer {
        let payer = self.payer.insecure_clone();
        self.create_consumer_for(&payer, name)
    }

    fn create_consumer_for(&mut self, creator: &Keypair, name: &str) -> Consumer {
        let router = self.create_router(name);
        let consumer = self.create_consumer_on(creator, name, router);
        // The first pointing needs no role: the router's creator does it.
        let payer = self.payer.insecure_clone();
        self.init_consumer_as(&payer, router, consumer.address)
            .unwrap();
        consumer
    }

    /// A consumer bound to an existing `router`, without pointing the router
    /// back. Two consumers can share one router this way.
    pub fn create_consumer_on(
        &mut self,
        creator: &Keypair,
        name: &str,
        router: Pubkey,
    ) -> Consumer {
        let nonce = self.next_nonce();
        self.create_consumer_as(creator, name, nonce, router)
            .unwrap();
        Consumer {
            name: name.to_string(),
            wat: wat_of(name),
            creator: creator.pubkey(),
            nonce,
            address: consumer_pda(&creator.pubkey(), nonce),
            router,
        }
    }

    /// A new salt. A nonce belongs to one creator. Thus a counter here keeps
    /// each mint apart.
    fn next_nonce(&mut self) -> u64 {
        self.nonce += 1;
        self.nonce
    }

    pub fn consumer_state(&self, consumer: &Consumer) -> uscribe_single_val_consumer::Consumer {
        self.fetch(&consumer.address)
    }

    /// Drives `verifier.poke` with a signed message. Every consumer is bound
    /// to a router, thus the poke always carries it.
    pub fn poke(&mut self, consumer: &Consumer, age: u64, val: u128) -> TxResult {
        self.poke_with_router(consumer, age, val, consumer.router)
    }

    /// `poke` that also tells `router` to pull.
    pub fn poke_with_router(
        &mut self,
        consumer: &Consumer,
        age: u64,
        val: u128,
        router: Pubkey,
    ) -> TxResult {
        self.poke_with(
            consumer,
            PokeArgs {
                router: Some(router),
                ..PokeArgs::new(age, val)
            },
        )
    }

    /// Pokes in one transaction. It puts open, accumulate and finalize in
    /// three instructions. A small `bar` of about 11 signatures works this
    /// way on chain. A larger `bar` needs more than one transaction.
    pub fn poke_with(&mut self, consumer: &Consumer, args: PokeArgs) -> TxResult {
        let wat = args.wat.unwrap_or(consumer.wat);
        let payload = args
            .payload
            .unwrap_or_else(|| encode_poke_data(args.age, args.val));
        let proof_uri = args.proof_uri.unwrap_or_else(|| "ipfs://proof".to_string());
        let signed_digest = digest_of(&wat, &payload, &proof_uri);
        let sigs = args.sigs.unwrap_or_else(|| {
            self.validators[..BAR as usize]
                .iter()
                .map(|v| v.sign(&signed_digest))
                .collect()
        });
        let payer = self.payer.pubkey();
        let scratch = poke_scratch_pda(&payer, &wat);

        let cu = ComputeBudgetInstruction::set_compute_unit_limit(1_400_000);
        let open = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeOpen {
                config: verifier_config(),
                scratch,
                payer,
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeOpen {
                wat,
                digest: signed_digest,
            }
            .data(),
        };
        let accumulate = Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeAccumulate {
                config: verifier_config(),
                scratch,
                payer,
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeAccumulate { sigs }.data(),
        };
        let mut finalize_accounts = verifier::accounts::PokeFinalize {
            config: verifier_config(),
            scratch,
            payer,
            // The authority follows the finalize arguments, as the verifier
            // derives it. A test that substitutes the payload fails earlier,
            // at the scratch digest.
            poke_authority: poke_authority_pda(&wat, &payload, &proof_uri),
            consumer_program: uscribe_single_val_consumer::ID,
            consumer: args.consumer.unwrap_or(consumer.address),
        }
        .to_account_metas(None);
        let router = if args.omit_router {
            None
        } else {
            Some(args.router.unwrap_or(consumer.router))
        };
        finalize_accounts.extend(router_metas(router));
        let finalize = Instruction {
            program_id: verifier::ID,
            accounts: finalize_accounts,
            data: verifier::instruction::PokeFinalize {
                wat,
                payload,
                proof_uri,
            }
            .data(),
        };
        self.send_ixs(&[cu, open, accumulate, finalize], &[])
    }

    /// `offboard` / `onboard` against the consumer's own bound router.
    pub fn offboard_as(
        &mut self,
        authority: &Keypair,
        consumer: &Consumer,
        onboard: bool,
    ) -> TxResult {
        self.offboard_with_router(authority, consumer, onboard, consumer.router)
    }

    /// `offboard` / `onboard` naming `router` explicitly, so a test can pass
    /// one the consumer is not bound to.
    pub fn offboard_with_router(
        &mut self,
        authority: &Keypair,
        consumer: &Consumer,
        onboard: bool,
        router: Pubkey,
    ) -> TxResult {
        let ix = if onboard {
            Instruction {
                program_id: uscribe_single_val_consumer::ID,
                accounts: uscribe_single_val_consumer::accounts::Onboard {
                    factory: val_factory(),
                    consumer: consumer.address,
                    authority: authority.pubkey(),
                }
                .to_account_metas(None),
                data: uscribe_single_val_consumer::instruction::Onboard {}.data(),
            }
        } else {
            Instruction {
                program_id: uscribe_single_val_consumer::ID,
                accounts: uscribe_single_val_consumer::accounts::Offboard {
                    factory: val_factory(),
                    consumer: consumer.address,
                    authority: authority.pubkey(),
                    router_program: uscribe_single_val_router::ID,
                    router,
                }
                .to_account_metas(None),
                data: uscribe_single_val_consumer::instruction::Offboard {}.data(),
            }
        };
        let a = authority.insecure_clone();
        self.send(ix, &[&a])
    }

    pub fn val_role_ix(&self, data: Vec<u8>, authority: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_consumer::ID,
            accounts: uscribe_single_val_consumer::accounts::SetOwner {
                factory: val_factory(),
                authority,
            }
            .to_account_metas(None),
            data,
        }
    }

    pub fn read_ix(&self, consumer: Pubkey, data: Vec<u8>) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_consumer::ID,
            accounts: uscribe_single_val_consumer::accounts::Read { consumer }
                .to_account_metas(None),
            data,
        }
    }

    //------------------------------------------------------------------------------
    // Router Instructions

    pub fn init_router_factory_ix(&self, owner: Pubkey, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::InitFactory {
                factory: router_factory(),
                payer,
                program: uscribe_single_val_router::ID,
                program_data: program_data_address(&uscribe_single_val_router::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::InitFactory { owner }.data(),
        }
    }

    pub fn init_router_factory(&mut self, owner: Pubkey) -> TxResult {
        let ix = self.init_router_factory_ix(owner, self.payer.pubkey());
        self.send(ix, &[])
    }

    pub fn create_router_as(&mut self, creator: &Keypair, name: &str, nonce: u64) -> TxResult {
        let ix = Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::Create {
                factory: router_factory(),
                router: router_pda(&creator.pubkey(), nonce),
                creator: creator.pubkey(),
                payer: creator.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::Create {
                name: name.to_string(),
                nonce,
            }
            .data(),
        };
        let c = creator.insecure_clone();
        self.send(ix, &[&c])
    }

    /// Mints an unpointed router, paid by the payer. `set_consumer` points it.
    pub fn create_router(&mut self, name: &str) -> Pubkey {
        let payer = self.payer.insecure_clone();
        self.create_router_for(&payer, name)
    }

    fn create_router_for(&mut self, creator: &Keypair, name: &str) -> Pubkey {
        let nonce = self.next_nonce();
        self.create_router_as(creator, name, nonce).unwrap();
        router_pda(&creator.pubkey(), nonce)
    }

    pub fn init_consumer_ix(
        &self,
        router: Pubkey,
        consumer: Pubkey,
        creator: Pubkey,
    ) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::InitConsumer {
                router,
                consumer_program: uscribe_single_val_consumer::ID,
                consumer,
                creator,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::InitConsumer {}.data(),
        }
    }

    /// The first pointing of a fresh router. Permissionless: the router's
    /// creator signs, not the factory owner.
    pub fn init_consumer_as(
        &mut self,
        creator: &Keypair,
        router: Pubkey,
        consumer: Pubkey,
    ) -> TxResult {
        let ix = self.init_consumer_ix(router, consumer, creator.pubkey());
        let c = creator.insecure_clone();
        self.send(ix, &[&c])
    }

    fn set_consumer_ix(&self, router: Pubkey, consumer: Pubkey, authority: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::SetConsumer {
                factory: router_factory(),
                router,
                consumer_program: uscribe_single_val_consumer::ID,
                consumer,
                authority,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::SetConsumer {}.data(),
        }
    }

    pub fn set_consumer_as(
        &mut self,
        authority: &Keypair,
        router: Pubkey,
        consumer: Pubkey,
    ) -> TxResult {
        let ix = self.set_consumer_ix(router, consumer, authority.pubkey());
        let a = authority.insecure_clone();
        self.send(ix, &[&a])
    }

    pub fn router_role_ix(&self, data: Vec<u8>, authority: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::SetOwner {
                factory: router_factory(),
                authority,
            }
            .to_account_metas(None),
            data,
        }
    }

    pub fn router_read_ix(&self, router: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::ReadWithAge { router }
                .to_account_metas(None),
            data: uscribe_single_val_router::instruction::ReadWithAge {}.data(),
        }
    }

    /// A `pull` built by hand, to test the router on its own. The usual path
    /// is a CPI from the consumer during a poke.
    pub fn pull_ix(&self, router: Pubkey, consumer: Pubkey) -> Instruction {
        Instruction {
            program_id: uscribe_single_val_router::ID,
            accounts: uscribe_single_val_router::accounts::Pull { router, consumer }
                .to_account_metas(None),
            data: uscribe_single_val_router::instruction::Pull {}.data(),
        }
    }

    /// Anyone can pull. There is no signer account.
    pub fn pull(&mut self, router: Pubkey, consumer: Pubkey) -> TxResult {
        let ix = self.pull_ix(router, consumer);
        self.send(ix, &[])
    }

    pub fn router_of(&self, router: &Pubkey) -> uscribe_single_val_router::Router {
        self.fetch(router)
    }
}

/// A plain copy of the zero-copy `VerifierConfig`.
pub struct VerifierCfg {
    pub validators: [[u8; 20]; 256],
    pub owner: Pubkey,
    pub bar: u8,
}

/// Overrides for `poke_with`; unset fields get valid defaults.
#[derive(Default)]
pub struct PokeArgs {
    pub age: u64,
    pub val: u128,
    pub wat: Option<[u8; 32]>,
    pub payload: Option<Vec<u8>>,
    pub proof_uri: Option<String>,
    pub sigs: Option<Vec<Signature>>,
    pub consumer: Option<Pubkey>,
    /// The router the poke carries. `None` means the consumer's own, which
    /// is what a real poke does: every consumer is bound to one.
    pub router: Option<Pubkey>,
    /// Sends no router accounts at all, to drive the `RouterMissing` path.
    pub omit_router: bool,
}

impl PokeArgs {
    pub fn new(age: u64, val: u128) -> Self {
        Self {
            age,
            val,
            ..Default::default()
        }
    }
}

//------------------------------------------------------------------------------
// Assertions & Event Parsing
/// Demands the transaction failed with `code`: an Anchor error name
/// (`"StaleMessage"`, `"ConstraintOwner"`) or any distinctive log substring
/// (`"already in use"`).
#[track_caller]
pub fn assert_err(res: TxResult, code: &str) {
    assert_err_any(res, &[code])
}

/// `assert_err` for a call that can fail in more than one correct way. Each
/// listed code must be correct. Give the reason at the call site.
#[track_caller]
pub fn assert_err_any(res: TxResult, codes: &[&str]) {
    match res {
        Ok(meta) => panic!(
            "expected one of {codes:?}, but the call succeeded:\n{:#?}",
            meta.logs
        ),
        Err(fail) => {
            let text = format!("{:?}\n{}", fail.err, fail.meta.logs.join("\n"));
            assert!(
                codes.iter().any(|c| text.contains(c)),
                "expected one of {codes:?}, got:\n{text}"
            );
        }
    }
}

/// Reads every `T` event from a transaction's logs.
pub fn events_of<T: Discriminator + AnchorDeserialize>(meta: &TransactionMetadata) -> Vec<T> {
    meta.logs
        .iter()
        .filter_map(|l| l.strip_prefix("Program data: "))
        .filter_map(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
        .filter(|data| data.len() >= 8 && data[..8] == T::DISCRIMINATOR[..])
        .map(|data| T::deserialize(&mut &data[8..]).unwrap())
        .collect()
}

/// The single `T` event in the transaction, or panics.
#[track_caller]
pub fn event_of<T: Discriminator + AnchorDeserialize>(meta: &TransactionMetadata) -> T {
    let mut events = events_of::<T>(meta);
    assert_eq!(events.len(), 1, "expected exactly one event of this type");
    events.pop().unwrap()
}
