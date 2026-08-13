//! PDAs, the Chronicle Signed Message, and the poke flow.

use solana_program::keccak;
use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::Result;
use k256::ecdsa::{RecoveryId, SigningKey};
use solana_sdk::instruction::Instruction;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use verifier::crypto::EcdsaData;

use crate::rpc::Rpc;

// ── PDAs ────────────────────────────────────────────────────────────────────

pub fn verifier_config(verifier_id: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[verifier::VerifierConfig::SEED], verifier_id).0
}

pub fn val_factory(val_id: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[uscribe_val_consumer::Factory::SEED], val_id).0
}

pub fn val_store(val_id: &Pubkey, index: u64) -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_val_consumer::ValStore::SEED, &index.to_le_bytes()],
        val_id,
    )
    .0
}

pub fn router_factory(router_id: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[uscribe_val_router::Factory::SEED], router_id).0
}

pub fn route(router_id: &Pubkey, index: u64) -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_val_router::Route::SEED, &index.to_le_bytes()],
        router_id,
    )
    .0
}

/// One scratch per `(opener, wat)`: a relayer reuses it for every poke of a feed.
pub fn poke_scratch(verifier_id: &Pubkey, opener: &Pubkey, wat: &[u8; 32]) -> Pubkey {
    Pubkey::find_program_address(
        &[verifier::PokeScratch::SEED, opener.as_ref(), wat],
        verifier_id,
    )
    .0
}

// ── message encoding (mirrors the programs and EVM uScribe) ─────────────────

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
        &verifier::crypto::scheme_ecdsa(),
        wat,
        payload,
        proof_uri,
    )
}

// ── validators (local testing only) ─────────────────────────────────────────

pub struct Validator {
    pub sk: SigningKey,
    /// 20-byte EVM-style address: `keccak256(pubkey)[12..]`.
    pub addr: [u8; 20],
}

impl Validator {
    /// Signs a 32-byte digest raw, low-s, EVM `v = 27|28`.
    pub fn sign(&self, digest: &[u8; 32]) -> EcdsaData {
        let (mut sig, mut recid) = self.sk.sign_prehash_recoverable(digest).unwrap();
        if let Some(low) = sig.normalize_s() {
            sig = low;
            recid = RecoveryId::from_byte(recid.to_byte() ^ 1).unwrap();
        }
        EcdsaData {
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

// ── the poke flow ───────────────────────────────────────────────────────────

/// Signatures per accumulate instruction — 65 bytes each against the
/// 1232-byte packet cap.
///
/// Two limits, because the combined transaction carries `open` and `finalize`
/// too: `open + accumulate(n) + finalize` measures 1180 bytes at n=8 and 1245
/// at n=9, while a lone `accumulate(13)` is 1198. Exceeding either builds a
/// transaction the cluster silently drops.
const SIGS_PER_COMBINED_TX: usize = 8;
const SIGS_PER_TX: usize = 13;

/// Pokes a consumer through the verifier's scratch flow, refreshing the route
/// mirror in the same transaction as the finalize so readers never see the
/// consumer move without the route following.
///
/// Small bars batch `open + accumulate + finalize + refresh` into one atomic
/// transaction; larger ones spill the accumulate step across extra
/// transactions first.
#[allow(clippy::too_many_arguments)]
pub fn poke(
    rpc: &Rpc,
    verifier_id: &Pubkey,
    consumer_program: &Pubkey,
    consumer_store: &Pubkey,
    route: Option<(Pubkey, Pubkey)>,
    wat: [u8; 32],
    payload: Vec<u8>,
    proof_uri: String,
    sigs: Vec<EcdsaData>,
    opener: &Keypair,
) -> Result<()> {
    let config = verifier_config(verifier_id);
    let digest = digest_of(&wat, &payload, &proof_uri);
    let scratch = poke_scratch(verifier_id, &opener.pubkey(), &wat);

    let open = Instruction {
        program_id: *verifier_id,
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
    let per_tx = if sigs.len() <= SIGS_PER_COMBINED_TX { SIGS_PER_COMBINED_TX } else { SIGS_PER_TX };
    let batches: Vec<Instruction> = sigs
        .chunks(per_tx)
        .map(|chunk| Instruction {
            program_id: *verifier_id,
            accounts: verifier::accounts::PokeAccumulate {
                config,
                scratch,
                payer: opener.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::PokeAccumulate { sigs: chunk.to_vec() }.data(),
        })
        .collect();

    let finalize = Instruction {
        program_id: *verifier_id,
        accounts: verifier::accounts::PokeFinalize {
            config,
            scratch,
            payer: opener.pubkey(),
            consumer_program: *consumer_program,
            consumer_store: *consumer_store,
        }
        .to_account_metas(None),
        data: verifier::instruction::PokeFinalize { wat, payload, proof_uri }.data(),
    };

    // Refreshing the mirror is a sibling instruction, not a nested CPI: the
    // route account would otherwise have to be threaded through the verifier
    // and the consumer, making the router a dependency of both.
    let refresh = route.map(|(route, store)| Instruction {
        program_id: uscribe_val_router::ID,
        accounts: uscribe_val_router::accounts::Refresh {
            route,
            consumer_program: *consumer_program,
            store,
        }
        .to_account_metas(None),
        data: uscribe_val_router::instruction::Refresh {}.data(),
    });

    if batches.len() <= 1 {
        // The common case: the whole poke is one atomic transaction.
        let mut ixs = vec![open];
        ixs.extend(batches);
        ixs.push(finalize);
        ixs.extend(refresh);
        return rpc.send_with_budget(&ixs, opener, &[]);
    }

    let mut first = vec![open];
    first.push(batches[0].clone());
    rpc.send_with_budget(&first, opener, &[])?;
    for batch in &batches[1..] {
        rpc.send_with_budget(std::slice::from_ref(batch), opener, &[])?;
    }
    // Finalize and refresh stay atomic: the mirror never lags a landed poke.
    let mut last = vec![finalize];
    last.extend(refresh);
    rpc.send_with_budget(&last, opener, &[])
}
