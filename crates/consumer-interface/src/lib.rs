//! # uScribe consumer interface + helpers
//!
//! The verifier is the poke entrypoint: it validates a poke and then CPIs
//! ("pokes") the named consumer with the verified `(wat, age, payload)`. This
//! crate holds the shared bits for that hand-off:
//!
//! - `scheme_ecdsa` / `chronicle_signed_message` — reconstruct the Chronicle
//!   Signed Message digest (byte-identical to the EVM oracle) the verifier
//!   checks the signatures against.
//! - the `consume(wat, age, payload)` ABI (discriminator + CPI helper) the
//!   verifier uses to drive *any* consumer without depending on it.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::invoke_signed;

/// Anchor discriminator for a consumer's `consume(wat, age, payload)` instruction.
pub const CONSUME_DISCRIMINATOR: [u8; 8] = [65, 178, 141, 13, 95, 57, 76, 154];

/// Arguments of `consume`, in Anchor instruction-argument order.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct ConsumeArgs {
    pub wat: [u8; 32],
    pub age: u64,
    pub payload: Vec<u8>,
}

/// CPIs `consume` on `consumer_program`, signed by `authority` (the verifier's
/// global config PDA — the consumer's proof the data is verified). Account
/// layout the consumer must expose:
///   0: authority (signer)  — the verifier PDA; checked by the consumer
///   1: store (writable)    — the per-wat store, seeds `["…", wat]`
///   2..: extra             — e.g. `[payer, system_program]`
pub fn cpi_consume<'info>(
    consumer_program: AccountInfo<'info>,
    authority: AccountInfo<'info>,
    store: AccountInfo<'info>,
    extra: &[AccountInfo<'info>],
    args: ConsumeArgs,
    signer_seeds: &[&[&[u8]]],
) -> Result<()> {
    let mut data = CONSUME_DISCRIMINATOR.to_vec();
    args.serialize(&mut data)?;

    let mut metas = Vec::with_capacity(2 + extra.len());
    metas.push(AccountMeta::new_readonly(*authority.key, true));
    metas.push(AccountMeta::new(*store.key, false));

    let mut infos = Vec::with_capacity(3 + extra.len());
    infos.push(authority);
    infos.push(store);
    for acc in extra {
        metas.push(AccountMeta {
            pubkey: *acc.key,
            is_signer: acc.is_signer,
            is_writable: acc.is_writable,
        });
        infos.push(acc.clone());
    }

    let ix = Instruction { program_id: *consumer_program.key, accounts: metas, data };
    infos.push(consumer_program);
    invoke_signed(&ix, &infos, signer_seeds).map_err(Into::into)
}

/// The "ECDSA" scheme tag, right-padded to 32 bytes (Solidity `bytes32`).
pub fn scheme_ecdsa() -> [u8; 32] {
    let mut s = [0u8; 32];
    s[..5].copy_from_slice(b"ECDSA");
    s
}

/// `keccak256("\x19Chronicle Signed Message:\n32" ++ keccak256(scheme ++ wat ++
/// payload ++ proofURI))` — byte-identical to the EVM oracle.
pub fn chronicle_signed_message(
    scheme: &[u8; 32],
    wat: &[u8; 32],
    payload: &[u8],
    proof_uri: &str,
) -> [u8; 32] {
    let mut inner = Vec::with_capacity(64 + payload.len() + proof_uri.len());
    inner.extend_from_slice(scheme);
    inner.extend_from_slice(wat);
    inner.extend_from_slice(payload);
    inner.extend_from_slice(proof_uri.as_bytes());
    let inner_hash = keccak::hash(&inner).to_bytes();

    let mut outer = Vec::with_capacity(29 + 32);
    outer.extend_from_slice(b"\x19Chronicle Signed Message:\n32");
    outer.extend_from_slice(&inner_hash);
    keccak::hash(&outer).to_bytes()
}
