//! PDAs, the Chronicle Signed Message, and the poke flow.

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::Result;
use k256::ecdsa::{RecoveryId, SigningKey};
use solana_packet::PACKET_DATA_SIZE;
use solana_program::keccak;
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::message::Message;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk::transaction::Transaction;
use solana_sdk_ids::system_program;
use uscribe_verifier::crypto::Signature;

use crate::rpc::{compute_budget, Rpc};

//------------------------------------------------------------------------------
// PDAs

pub fn verifier_config() -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_verifier::VerifierConfig::SEED],
        &uscribe_verifier::ID,
    )
    .0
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

/// The verifier's poke signer for these finalize arguments: the PDA
/// `["poke", args.digest()]`.
pub fn poke_signer(wat: &[u8; 32], payload: &[u8], proof_uri: &str) -> Pubkey {
    let args = consumer_interface::PokeArgs {
        wat: *wat,
        payload: payload.to_vec(),
        proof_uri: proof_uri.to_string(),
    };
    let (signer, _bump) = args.find_signer(&uscribe_verifier::ID);
    signer
}

/// One scratch per `(opener, wat)`: a relayer reuses it for every poke of a consumer.
pub fn poke_scratch(opener: &Pubkey, wat: &[u8; 32]) -> Pubkey {
    Pubkey::find_program_address(
        &[uscribe_verifier::PokeScratch::SEED, opener.as_ref(), wat],
        &uscribe_verifier::ID,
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
    uscribe_verifier::crypto::chronicle_signed_message(
        &uscribe_verifier::crypto::SCHEME_ECDSA,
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

/// `count` validators with distinct `addr[0]` (the validator set slot index).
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

/// The instructions of one poke by `payer`.
struct PokeIxs {
    payer: Pubkey,
    config: Pubkey,
    scratch: Pubkey,
    open: Instruction,
    finalize: Instruction,
}

impl PokeIxs {
    fn new(
        consumer: &Pubkey,
        router: Option<Pubkey>,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
        payer: Pubkey,
    ) -> Self {
        let config = verifier_config();
        let digest = digest_of(&wat, &payload, &proof_uri);
        let scratch = poke_scratch(&payer, &wat);

        let open = Instruction {
            program_id: uscribe_verifier::ID,
            accounts: uscribe_verifier::accounts::PokeOpen {
                config,
                scratch,
                payer,
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_verifier::instruction::PokeOpen { wat, digest }.data(),
        };

        let mut finalize_accounts = uscribe_verifier::accounts::PokeFinalize {
            config,
            scratch,
            payer,
            poke_signer: poke_signer(&wat, &payload, &proof_uri),
            consumer_program: uscribe_single_val_consumer::ID,
            consumer: *consumer,
        }
        .to_account_metas(None);
        // The router rides along on finalize; the consumer pulls it mid-poke.
        if let Some(router) = router {
            finalize_accounts.push(AccountMeta::new_readonly(
                uscribe_single_val_router::ID,
                false,
            ));
            finalize_accounts.push(AccountMeta::new(router, false));
        }
        let finalize = Instruction {
            program_id: uscribe_verifier::ID,
            accounts: finalize_accounts,
            data: uscribe_verifier::instruction::PokeFinalize {
                wat,
                payload,
                proof_uri,
            }
            .data(),
        };

        Self {
            payer,
            config,
            scratch,
            open,
            finalize,
        }
    }

    fn accumulate(&self, sigs: &[Signature]) -> Instruction {
        Instruction {
            program_id: uscribe_verifier::ID,
            accounts: uscribe_verifier::accounts::PokeAccumulate {
                config: self.config,
                scratch: self.scratch,
                payer: self.payer,
            }
            .to_account_metas(None),
            data: uscribe_verifier::instruction::PokeAccumulate {
                sigs: sigs.to_vec(),
            }
            .data(),
        }
    }

    /// Splits the poke into transactions that each fit a packet as
    /// `send_with_budget` sends them. The first is `open` plus the signatures
    /// that fit; the last is the rest plus `finalize` when they fit together,
    /// else `finalize` alone.
    fn plan(&self, mut sigs: &[Signature]) -> Vec<Vec<Instruction>> {
        let fits = |ixs: &[Instruction]| tx_size(&self.payer, ixs) <= PACKET_DATA_SIZE;
        let mut txs = vec![];
        let mut tx = vec![self.open.clone()];
        loop {
            let mut n = 0;
            while n < sigs.len() {
                tx.push(self.accumulate(&sigs[..n + 1]));
                let ok = fits(&tx);
                tx.pop();
                if !ok {
                    break;
                }
                n += 1;
            }
            if n == 0 && tx.is_empty() {
                // One signature never fits: send it anyway and let the cluster say so.
                n = 1;
            }
            if n > 0 {
                tx.push(self.accumulate(&sigs[..n]));
                sigs = &sigs[n..];
            }
            if sigs.is_empty() {
                tx.push(self.finalize.clone());
                if fits(&tx) {
                    // The common case: one transaction.
                    txs.push(tx);
                } else {
                    tx.pop();
                    txs.push(tx);
                    txs.push(vec![self.finalize.clone()]);
                }
                return txs;
            }
            txs.push(std::mem::take(&mut tx));
        }
    }
}

/// The wire size of `ixs` with the compute-budget instruction in front and
/// `payer` as the one signer.
fn tx_size(payer: &Pubkey, ixs: &[Instruction]) -> usize {
    let mut all = vec![compute_budget()];
    all.extend_from_slice(ixs);
    let tx = Transaction::new_unsigned(Message::new(&all, Some(payer)));
    1 + 64 * tx.signatures.len() + tx.message_data().len()
}

/// Pokes `consumer` through the scratch flow, in as few transactions as fit.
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
    let ixs = PokeIxs::new(consumer, router, wat, payload, proof_uri, opener.pubkey());
    for tx in ixs.plan(&sigs) {
        rpc.send_with_budget(&tx, opener, &[])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIG_LEN: usize = 65;
    const DISC_LEN: usize = 8;

    fn cid_uri() -> String {
        format!("ipfs://{}", "b".repeat(59))
    }

    fn signed(count: usize, proof_uri: &str) -> (PokeIxs, Vec<Signature>) {
        let wat = wat_of("ETH/USD");
        let payload = encode_poke_data(1_700_000_000, 3000 * 10u128.pow(18));
        let digest = digest_of(&wat, &payload, proof_uri);
        let sigs = gen_validators(count)
            .iter()
            .map(|v| v.sign(&digest))
            .collect();
        let ixs = PokeIxs::new(
            &Pubkey::new_unique(),
            Some(Pubkey::new_unique()),
            wat,
            payload,
            proof_uri.to_string(),
            Keypair::new().pubkey(),
        );
        (ixs, sigs)
    }

    fn check(count: usize, proof_uri: &str) -> Vec<usize> {
        let (ixs, sigs) = signed(count, proof_uri);
        let plan = ixs.plan(&sigs);
        let sizes: Vec<usize> = plan.iter().map(|tx| tx_size(&ixs.payer, tx)).collect();
        for (tx, size) in plan.iter().zip(&sizes) {
            assert!(*size <= PACKET_DATA_SIZE, "{size} bytes, {} ixs", tx.len());
        }

        let flat: Vec<&Instruction> = plan.iter().flatten().collect();
        assert_eq!(flat[0], &ixs.open);
        assert_eq!(*flat.last().unwrap(), &ixs.finalize);
        let mut at = 0;
        for ix in &flat[1..flat.len() - 1] {
            let n = (ix.data.len() - DISC_LEN - 4) / SIG_LEN;
            assert_eq!(**ix, ixs.accumulate(&sigs[at..at + n]));
            at += n;
        }
        assert_eq!(at, count);
        sizes
    }

    #[test]
    fn plan_one_signature_is_one_transaction() {
        assert_eq!(check(1, &cid_uri()).len(), 1);
    }

    #[test]
    fn plan_eight_signatures() {
        check(8, &cid_uri());
    }

    #[test]
    fn plan_nine_signatures() {
        check(9, &cid_uri());
    }

    #[test]
    fn plan_thirteen_signatures() {
        check(13, &cid_uri());
    }

    #[test]
    fn plan_twenty_signatures() {
        check(20, &cid_uri());
    }

    #[test]
    fn plan_thirteen_signatures_with_a_long_uri() {
        check(13, &"u".repeat(256));
    }
}
