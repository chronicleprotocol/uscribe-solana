//! Generators for the Chronicle `Auth` / `Toll` account contexts over the
//! [`crate::membership`] PDA model.
//!
//! Anchor's `#[program]` does not expand inner macros, so instruction *handlers*
//! can't be macro-injected — but the verbose `#[derive(Accounts)]` contexts can.
//! Each program invokes the macros at crate root and writes one-line handlers:
//!
//! ```ignore
//! chronicle_std::membership!();     // the program-owned Membership type
//! chronicle_std::auth_accounts!();  // Rely / Deny contexts
//! chronicle_std::toll_accounts!();  // Kiss / Diss contexts
//!
//! pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
//!     ctx.accounts.new_member.grant(who, chronicle_std::AUTHED, ctx.bumps.new_member);
//!     emit!(chronicle_std::AuthGranted { caller: *ctx.accounts.authority.key, who });
//!     Ok(())
//! }
//! ```
//!
//! All four are guarded by the caller being **authed** (matching uScribe, where
//! `toll_auth() == auth`), via the caller's `[AUTHED_SEED, caller]` marker.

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
                space = 8 + Membership::INIT_SPACE,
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
                space = 8 + Membership::INIT_SPACE,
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
