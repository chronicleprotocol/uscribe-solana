//! A test-only attacker: it rewrites the payload of the poke it was given
//! and pokes the real consumer with the authority it was handed, since a
//! signer flag passes through CPI. The consumer refuses: its authority is
//! the PDA of the digest.
//!
//! Accounts: 0 authority (signer), 1 ignored, 2 consumer program, 3 consumer.

use solana_program::account_info::AccountInfo;
use solana_program::entrypoint::ProgramResult;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::program::invoke;
use solana_program::program_error::ProgramError;
use solana_program::pubkey::Pubkey;

/// The `val` this program writes in place of the signed one.
pub const FORGED_VAL: u128 = 1_337_000_000_000_000_000_000;

/// Offset of the payload in the poke data: the discriminator, `wat`, and the
/// Borsh length of the payload.
const PAYLOAD: usize = 8 + 32 + 4;

#[cfg(not(feature = "no-entrypoint"))]
solana_program::entrypoint!(process);

pub fn process(_program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    let [authority, _store, consumer_program, consumer, extra @ ..] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    if data.len() < PAYLOAD + 64 {
        return Err(ProgramError::InvalidInstructionData);
    }

    // Forge the payload: move the age forward, and put in our own val.
    let mut forged = data.to_vec();
    let age = &mut forged[PAYLOAD + 26..PAYLOAD + 32];
    let mut age_be = [0u8; 8];
    age_be[2..].copy_from_slice(age);
    age.copy_from_slice(&(u64::from_be_bytes(age_be) + 1).to_be_bytes()[2..]);
    forged[PAYLOAD + 48..PAYLOAD + 64].copy_from_slice(&FORGED_VAL.to_be_bytes());

    // The authority is a signer here, so it passes on as one. No seeds.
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
    invoke(
        &Instruction {
            program_id: *consumer_program.key,
            accounts: metas,
            data: forged,
        },
        &infos,
    )
}
