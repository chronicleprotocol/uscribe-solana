//! A test-only verifier consumers must not trust.
//!
//! It pokes through [`cpi_poke`], the same call the real verifier makes, and
//! so signs with `["poke", digest]` derived under its own id. The digest is
//! right and the signature is real.

use anchor_lang::prelude::*;
use consumer_interface::{cpi_poke, PokeArgs};

declare_id!("2oDz4Fbj8tNHjrqjVmm9nGiG2Lqkfq2FVYr9sJRmAzcY");

#[program]
pub mod rogue_verifier {
    use super::*;

    /// Pokes the consumer with this program's own poke signer.
    ///
    /// Arguments:
    /// * `args` - The `wat`, the `payload` and the `proof_uri`.
    pub fn poke<'info>(ctx: Context<'info, Poke<'info>>, args: PokeArgs) -> Result<()> {
        cpi_poke(
            &crate::ID,
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.poke_signer.to_account_info(),
            ctx.accounts.consumer.to_account_info(),
            ctx.remaining_accounts,
            args,
        )
    }
}

/// Pokes a consumer that trusts somebody else.
#[derive(Accounts)]
pub struct Poke<'info> {
    /// The PDA `["poke", args.digest()]` of this program, which signs the CPI.
    /// CHECK: `cpi_poke` derives it and compares.
    pub poke_signer: UncheckedAccount<'info>,
    /// CHECK: the consumer program to call.
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: the consumer to poke, which refuses this signer.
    #[account(mut)]
    pub consumer: UncheckedAccount<'info>,
}
