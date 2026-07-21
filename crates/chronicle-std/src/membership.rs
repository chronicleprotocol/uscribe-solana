use anchor_lang::prelude::*;

/// Seed prefix for authed-membership PDAs (the `Auth` set).
pub const AUTHED_SEED: &[u8] = b"authed";

// Events mirror Chronicle's `IAuth` exactly.

/// `IAuth.AuthGranted` — a member was `rely`'d.
#[event]
pub struct AuthGranted {
    pub caller: Pubkey,
    pub who: Pubkey,
}

/// `IAuth.AuthRenounced` — a member was `deny`'d.
#[event]
pub struct AuthRenounced {
    pub caller: Pubkey,
    pub who: Pubkey,
}

/// Declares a program-owned `Membership` account: a marker PDA at
/// `[AUTHED_SEED, member]` whose **existence** is the membership.
///
/// Anchor's `#[account]` fixes the owner to the *using* program (`crate::ID`),
/// so the type is generated per program. Call `chronicle_std::membership!();`
/// once at your crate root (it needs `use anchor_lang::prelude::*;` in scope).
///
/// - Add a member: `#[account(init, seeds = [AUTHED_SEED, who], ...)]`.
/// - Remove a member: `#[account(mut, close = to, seeds = [AUTHED_SEED, who], ...)]`.
/// - Guard "caller is authed": take `[AUTHED_SEED, caller]` as an account — if
///   the caller isn't a member it doesn't exist and the instruction can't run.
/// - Inherit another program's set: `seeds::program = <that program>`.
#[macro_export]
macro_rules! membership {
    () => {
        // `Pubkey` is spelled unqualified on purpose: Anchor's IDL builder only
        // maps it to the builtin `pubkey` type by that exact name.
        #[account]
        #[derive(InitSpace)]
        pub struct Membership {
            /// The authed address this marker represents.
            pub who: Pubkey,
            pub bump: u8,
        }

        impl Membership {
            /// Populates a freshly `init`'d marker.
            pub fn grant(&mut self, who: Pubkey, bump: u8) {
                self.who = who;
                self.bump = bump;
            }
        }
    };
}
