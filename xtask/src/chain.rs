//! PDAs, the Chronicle Signed Message, and the poke flow.

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::Result;
use k256::ecdsa::{RecoveryId, SigningKey};
use solana_program::keccak;
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use verifier::crypto::Signature;

use crate::rpc::Rpc;

//------------------------------------------------------------------------------
// PDAs
//
// Each derivation names the program by its `declare_id!` constant. xtask
// builds and deploys the programs in this repository, thus that is the only
// id it can mean. Pointing xtask at a cluster running other ids would take
// reading them from a deployment record, not a parameter here.

pub fn verifier_config() -> Pubkey {
    Pubkey::find_program_address(&[verifier::VerifierConfig::SEED], &verifier::ID).0
}

pub fn consumer_factory() -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_single_val_consumer::Factory::SEED],
        &uscribe_single_val_consumer::ID,
    )
    .0
}

pub fn consumer(creator: &Pubkey, nonce: u64) -> Pubkey {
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

pub fn router(creator: &Pubkey, nonce: u64) -> Pubkey {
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

/// The verifier's poke authority for the finalize arguments: the PDA
/// `["poke", poke_digest(args)]`. It signs the `poke` CPI, thus the relayer
/// must name it on finalize.
pub fn poke_authority(wat: &[u8; 32], payload: &[u8], proof_uri: &str) -> Pubkey {
    let args = consumer_interface::PokeArgs {
        wat: *wat,
        payload: payload.to_vec(),
        proof_uri: proof_uri.to_string(),
    };
    consumer_interface::expected_poke_authority(&verifier::ID, &args)
}

/// One scratch per `(opener, wat)`: a relayer reuses it for every poke of a consumer.
pub fn poke_scratch(opener: &Pubkey, wat: &[u8; 32]) -> Pubkey {
    Pubkey::find_program_address(
        &[verifier::PokeScratch::SEED, opener.as_ref(), wat],
        &verifier::ID,
    )
    .0
}

//------------------------------------------------------------------------------
// Message Encoding (mirrors the programs and EVM uScribe)

pub fn wat_of(name: &str) -> [u8; 32] {
    keccak::hash(name.as_bytes()).to_bytes()
}

/// `abi.encode(PokeData { uint48 age, uint128 val })`: two left-padded words.
pub fn encode_poke_data(age: u64, val: u128) -> Vec<u8> {
    let mut out = vec![0u8; 64];
    out[26..32].copy_from_slice(&age.to_be_bytes()[2..]);
    out[48..64].copy_from_slice(&val.to_be_bytes());
    out
}

pub fn digest_of(wat: &[u8; 32], payload: &[u8], proof_uri: &str) -> [u8; 32] {
    verifier::crypto::chronicle_signed_message(
        &verifier::crypto::SCHEME_ECDSA,
        wat,
        payload,
        proof_uri,
    )
}

//------------------------------------------------------------------------------
// Validators (local testing only)

pub struct Validator {
    pub sk: SigningKey,
    /// 20-byte EVM-style address: `keccak256(pubkey)[12..]`.
    pub addr: [u8; 20],
}

impl Validator {
    /// Signs a 32-byte digest raw, low-s, EVM `v = 27|28`.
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

/// `count` validators with distinct `addr[0]` (the registry slot index).
pub fn gen_validators(count: usize) -> Vec<Validator> {
    let mut out: Vec<Validator> = vec![];
    while out.len() < count {
        let sk = SigningKey::random(&mut k256::elliptic_curve::rand_core::OsRng);
        let pubkey = sk.verifying_key().to_encoded_point(false);
        let addr: [u8; 20] = keccak::hash(&pubkey.as_bytes()[1..]).to_bytes()[12..]
            .try_into()
            .unwrap();
        if out.iter().all(|o| o.addr[0] != addr[0]) {
            out.push(Validator { sk, addr });
        }
    }
    out
}

//------------------------------------------------------------------------------
// The Poke Flow

/// Signatures per accumulate instruction. Each one is 65 bytes, against a
/// packet limit of 1232 bytes.
///
/// Two limits, because the combined transaction carries `open` and `finalize`
/// too: `open + accumulate(n) + finalize` measures 1180 bytes at n=8 and 1245
/// at n=9, while a lone `accumulate(13)` is 1198. Exceeding either builds a
/// transaction the cluster silently drops.
const SIGS_PER_COMBINED_TX: usize = 8;
const SIGS_PER_TX: usize = 13;

/// Pokes a consumer through the verifier's scratch flow, refreshing the router
/// mirror in the same transaction as the finalize so readers never see the
/// consumer move without the router following.
///
/// Small bars batch `open + accumulate + finalize + refresh` into one atomic
/// transaction; larger ones spill the accumulate step across extra
/// transactions first.
#[allow(clippy::too_many_arguments)]
pub fn poke(
    rpc: &Rpc,
    consumer: &Pubkey,
    router: Option<Pubkey>,
    wat: [u8; 32],
    payload: Vec<u8>,
    proof_uri: String,
    sigs: Vec<Signature>,
    opener: &Keypair,
) -> Result<()> {
    let config = verifier_config();
    let digest = digest_of(&wat, &payload, &proof_uri);
    let scratch = poke_scratch(&opener.pubkey(), &wat);

    let open = Instruction {
        program_id: verifier::ID,
        accounts: verifier::accounts::PokeOpen {
            config,
            scratch,
            payer: opener.pubkey(),
            system_program: system_program::ID,
        }
        .to_account_metas(None),
        data: verifier::instruction::PokeOpen { wat, digest }.data(),
    };

    // One transaction only if the signatures also leave room for open+finalize.
    let per_tx = if sigs.len() <= SIGS_PER_COMBINED_TX {
        SIGS_PER_COMBINED_TX
    } else {
        SIGS_PER_TX
    };
    let batches: Vec<Instruction> = sigs
        .chunks(per_tx)
        .map(|chunk| Instruction {
            program_id: verifier::ID,
            accounts: verifier::accounts::PokeAccumulate {
                config,
                scratch,
                payer: opener.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeAccumulate {
                sigs: chunk.to_vec(),
            }
            .data(),
        })
        .collect();

    let mut finalize_accounts = verifier::accounts::PokeFinalize {
        config,
        scratch,
        payer: opener.pubkey(),
        poke_authority: poke_authority(&wat, &payload, &proof_uri),
        consumer_program: uscribe_single_val_consumer::ID,
        consumer: *consumer,
    }
    .to_account_metas(None);
    // The consumer pushes its new value into the router mid-poke, so the router
    // rides along as trailing accounts on finalize. Omit them and the poke
    // simply lands unlinked.
    if let Some(router) = router {
        finalize_accounts.push(AccountMeta::new_readonly(
            uscribe_single_val_router::ID,
            false,
        ));
        finalize_accounts.push(AccountMeta::new(router, false));
    }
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

    if batches.len() <= 1 {
        // The common case: the whole poke is one atomic transaction.
        let mut ixs = vec![open];
        ixs.extend(batches);
        ixs.push(finalize);
        return rpc.send_with_budget(&ixs, opener, &[]);
    }

    let mut first = vec![open];
    first.push(batches[0].clone());
    rpc.send_with_budget(&first, opener, &[])?;
    for batch in &batches[1..] {
        rpc.send_with_budget(std::slice::from_ref(batch), opener, &[])?;
    }
    // The push is inside finalize, so a landed poke and its mirror are always
    // the same transaction.
    rpc.send_with_budget(&[finalize], opener, &[])
}
