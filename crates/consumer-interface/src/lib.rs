//! # uScribe consumer interface + helpers
//!
//! Shared glue between the verifier (the poke entrypoint) and any consumer:
//!
//! - `scheme_ecdsa` / `chronicle_signed_message` — the Chronicle Signed Message
//!   digest, byte-identical to the EVM oracle.
//! - the `poke(wat, age, payload)` ABI (discriminator + CPI helper) the
//!   verifier drives consumers with, without depending on them.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::invoke_signed;

/// Anchor discriminator for a consumer's `poke(wat, payload, proof_uri)` instruction.
pub const POKE_DISCRIMINATOR: [u8; 8] = [46, 24, 16, 107, 212, 9, 17, 5];

/// Arguments of a consumer's `poke`, in Anchor instruction-argument order.
/// The payload is the signed bytes verbatim; its encoding is the consumer's
/// concern (the val consumer decodes a `(val, age)` uint256 pair).
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct PokeArgs {
    pub wat: [u8; 32],
    pub payload: Vec<u8>,
    /// The proof URI (eg ipfs://…) that was part of the signed message — the
    /// consumer stores it so every value is traceable to its proof.
    pub proof_uri: String,
}

/// CPIs `poke` on `consumer_program`, signed by `authority` (the verifier's
/// config PDA — the consumer's proof the data is verified). Account layout the
/// consumer must expose:
///   0: authority (signer)  — the verifier PDA; checked by the consumer
///   1: store (writable)    — the per-wat store
///   2..: extra             — consumer-specific, forwarded verbatim
pub fn cpi_poke<'info>(
    consumer_program: AccountInfo<'info>,
    authority: AccountInfo<'info>,
    store: AccountInfo<'info>,
    extra: &[AccountInfo<'info>],
    args: PokeArgs,
    signer_seeds: &[&[&[u8]]],
) -> Result<()> {
    let mut data = POKE_DISCRIMINATOR.to_vec();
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
