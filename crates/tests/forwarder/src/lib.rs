//! # Poke forwarder
//!
//! A test-only program. It plays the attacker in the arbitrary-CPI case.
//!
//! The verifier pokes whatever program the relayer names, and the poke
//! authority signs. Solana passes a signer flag on through CPI. Thus a
//! program that receives the authority can list it as a signer in a CPI of
//! its own, with no seeds. This program does that: it takes the poke it was
//! given, rewrites the payload, and pokes the real consumer with the
//! authority it was handed.
//!
//! With a fixed authority the consumer would accept that. With the authority
//! at `["poke", digest]` the consumer recomputes the digest from the forged
//! arguments, derives a different key, and refuses.
//!
//! Accounts:
//!   0: authority (signer)  - the poke authority the verifier gave.
//!   1: store               - ignored. The verifier puts the relayer's
//!                            `consumer` here.
//!   2: consumer program    - the real consumer program to poke.
//!   3: consumer            - the real consumer account.
//!   4..: extra             - passed on to the consumer.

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

    // Poke the real consumer. The authority is a signer here, thus we may
    // pass it on as one. No seeds needed.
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
