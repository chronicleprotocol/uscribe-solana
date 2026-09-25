//! # Rogue verifier
//!
//! A test-only program. It plays a verifier the consumer does not trust.
//!
//! The poke authority is the PDA `["poke", poke_digest(args)]` of the
//! verifier program. A consumer derives it under the verifier program it was
//! bound to. This program derives the same seeds under its own id, signs a
//! poke with that PDA, and passes the arguments on unchanged. The digest is
//! right, the program is wrong, thus the consumer must refuse. The forwarder
//! shows the digest binds; this shows the program id binds.
//!
//! Accounts:
//!   0: authority           - this program's poke authority for the data.
//!   1: consumer (writable) - the consumer to poke.
//!   2: consumer program    - the program to poke.
//!   3..: extra             - passed on to the consumer.
//!
//! Data: the consumer's `poke` instruction data, discriminator included.

use solana_program::account_info::AccountInfo;
use solana_program::entrypoint::ProgramResult;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::keccak;
use solana_program::program::invoke_signed;
use solana_program::program_error::ProgramError;
use solana_program::pubkey::Pubkey;

#[cfg(not(feature = "no-entrypoint"))]
solana_program::entrypoint!(process);

/// `keccak(wat ++ keccak(payload) ++ keccak(proof_uri))`, read straight from
/// the Borsh layout of `PokeArgs` after the 8-byte discriminator.
fn poke_digest(data: &[u8]) -> Result<[u8; 32], ProgramError> {
    let at = |i: usize, n: usize| {
        data.get(i..i + n)
            .ok_or(ProgramError::InvalidInstructionData)
    };
    let wat = at(8, 32)?;
    let payload_len = u32::from_le_bytes(at(40, 4)?.try_into().unwrap()) as usize;
    let payload = at(44, payload_len)?;
    let uri_start = 44 + payload_len;
    let uri_len = u32::from_le_bytes(at(uri_start, 4)?.try_into().unwrap()) as usize;
    let uri = at(uri_start + 4, uri_len)?;
    Ok(keccak::hashv(&[
        wat,
        &keccak::hash(payload).to_bytes(),
        &keccak::hash(uri).to_bytes(),
    ])
    .to_bytes())
}

pub fn process(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    let [authority, consumer, consumer_program, extra @ ..] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let digest = poke_digest(data)?;
    let (expected, bump) = Pubkey::find_program_address(&[b"poke", &digest], program_id);
    if *authority.key != expected {
        return Err(ProgramError::InvalidSeeds);
    }

    let mut metas = vec![
        AccountMeta::new_readonly(*authority.key, true),
        AccountMeta::new(*consumer.key, false),
    ];
    let mut infos = vec![authority.clone(), consumer.clone()];
    for acc in extra {
        metas.push(AccountMeta {
            pubkey: *acc.key,
            is_signer: acc.is_signer,
            is_writable: acc.is_writable,
        });
        infos.push(acc.clone());
    }
    infos.push(consumer_program.clone());
    invoke_signed(
        &Instruction {
            program_id: *consumer_program.key,
            accounts: metas,
            data: data.to_vec(),
        },
        &infos,
        &[&[b"poke", &digest, &[bump]]],
    )
}
