//! Generators for the Chronicle `Auth` / `Toll` account contexts, over the
//! [`crate::membership`] PDA model — as close as Anchor gets to inheriting
//! `Auth`/`Toll` on the EVM.
//!
//! Anchor's `#[program]` does not expand inner declarative macros, so an
//! instruction *handler* can't be macro-injected (Anchor would never see it as
//! an instruction). What it *can* generate is the verbose part — the
//! `#[derive(Accounts)]` contexts — leaving each program a trivial one-line
//! handler. Wiring:
//!
//! ```ignore
//! chronicle_std::membership!();     // the program-owned Membership type
//! chronicle_std::auth_accounts!();  // Rely / Deny contexts   (crate root)
//! chronicle_std::toll_accounts!();  // Kiss / Diss contexts   (crate root)
//!
//! #[program]
//! pub mod my_program {
//!     use super::*;
//!     // rely(address) — the whole handler, given the generated `Rely` context:
//!     pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
//!         ctx.accounts.new_member.grant(who, chronicle_std::AUTHED, ctx.bumps.new_member);
//!         emit!(chronicle_std::AuthGranted { caller: *ctx.accounts.authority.key, who });
//!         Ok(())
//!     }
//!     // deny / kiss / diss are the same shape (deny/diss just `emit!` + `Ok`).
//! }
//! ```
//!
//! All are guarded by the caller being **authed** (matching uScribe, where
//! `toll_auth() == auth`): the `caller_authed` account is the caller's
//! `[AUTHED_SEED, caller]` marker.

/// Generates the `Rely` and `Deny` account contexts. Invoke at crate root.
#[macro_export]
macro_rules! auth_accounts {
    () => {
        #[derive(Accounts)]
        #[instruction(who: Pubkey)]
        pub struct Rely<'info> {
            pub authority: Signer<'info>,
            #[account(seeds = [$crate::AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
            pub caller_authed: Account<'info, Membership>,
            #[account(
                init,
                payer = payer,
                space = Membership::SPACE,
                seeds = [$crate::AUTHED_SEED, who.as_ref()],
                bump,
            )]
            pub new_member: Account<'info, Membership>,
            #[account(mut)]
            pub payer: Signer<'info>,
            pub system_program: Program<'info, System>,
        }

        #[derive(Accounts)]
        #[instruction(who: Pubkey)]
        pub struct Deny<'info> {
            pub authority: Signer<'info>,
            #[account(seeds = [$crate::AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
            pub caller_authed: Account<'info, Membership>,
            #[account(mut, close = receiver, seeds = [$crate::AUTHED_SEED, who.as_ref()], bump = target.bump)]
            pub target: Account<'info, Membership>,
            #[account(mut)]
            pub receiver: SystemAccount<'info>,
        }
    };
}

/// Generates the `Kiss` and `Diss` account contexts. Invoke at crate root.
#[macro_export]
macro_rules! toll_accounts {
    () => {
        #[derive(Accounts)]
        #[instruction(who: Pubkey)]
        pub struct Kiss<'info> {
            pub authority: Signer<'info>,
            #[account(seeds = [$crate::AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
            pub caller_authed: Account<'info, Membership>,
            #[account(
                init,
                payer = payer,
                space = Membership::SPACE,
                seeds = [$crate::TOLLED_SEED, who.as_ref()],
                bump,
            )]
            pub new_member: Account<'info, Membership>,
            #[account(mut)]
            pub payer: Signer<'info>,
            pub system_program: Program<'info, System>,
        }

        #[derive(Accounts)]
        #[instruction(who: Pubkey)]
        pub struct Diss<'info> {
            pub authority: Signer<'info>,
            #[account(seeds = [$crate::AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
            pub caller_authed: Account<'info, Membership>,
            #[account(mut, close = receiver, seeds = [$crate::TOLLED_SEED, who.as_ref()], bump = target.bump)]
            pub target: Account<'info, Membership>,
            #[account(mut)]
            pub receiver: SystemAccount<'info>,
        }
    };
}
