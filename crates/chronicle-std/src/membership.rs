use anchor_lang::prelude::*;

/// Seed prefix for auth'ed-membership PDAs (the `Auth` set).
pub const AUTHED_SEED: &[u8] = b"authed";
/// Seed prefix for tolled-membership PDAs (the `Toll` set).
pub const TOLLED_SEED: &[u8] = b"tolled";

/// `set` id for the auth set (stored for off-chain filtering).
pub const AUTHED: u8 = 0;
/// `set` id for the toll set.
pub const TOLLED: u8 = 1;

// Events mirror Chronicle's `IAuth` / `IToll` exactly; the account's `set` byte
// carries the same distinction on-chain for off-chain filtering.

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

/// `IToll.TollGranted` — a member was `kiss`'d.
#[event]
pub struct TollGranted {
    pub caller: Pubkey,
    pub who: Pubkey,
}

/// `IToll.TollRenounced` — a member was `diss`'d.
#[event]
pub struct TollRenounced {
    pub caller: Pubkey,
    pub who: Pubkey,
}

/// Declares a program-owned `Membership` account — the Solana analogue of
/// Solidity `mapping(address => uint)`. Its **existence**, as a PDA owned by the
/// declaring program at seeds `[set_prefix, member]`, *is* the membership.
///
/// Anchor's `#[account]` fixes the owner to the *using* program (`crate::ID`), so
/// this type is generated per program via a macro rather than defined once. Call
/// `chronicle_std::membership!();` once at your crate root.
///
/// - Add a member: `#[account(init, seeds = [AUTHED_SEED, who], ...)]`.
/// - Remove a member: `#[account(mut, close = to, seeds = [AUTHED_SEED, who], ...)]`.
/// - Guard "caller is authed": take `[AUTHED_SEED, caller]` as an account — if the
///   caller isn't a member it doesn't exist and the instruction can't run.
/// - Inherit another program's set: `seeds::program = <that program>` on the PDA.
///
/// Enumeration (`authed()` / `tolled()` `address[]`) is off-chain via
/// `getProgramAccounts` filtered by discriminator + the `set` byte.
#[macro_export]
macro_rules! membership {
    () => {
        // `Pubkey` is spelled unqualified on purpose: Anchor's IDL builder only
        // maps it to the builtin `pubkey` type by that name, and treats a
        // fully-qualified path as a user type needing an `IdlBuild` impl. The
        // macro therefore requires `use anchor_lang::prelude::*;` at the call site.
        #[account]
        pub struct Membership {
            /// The authed/tolled address this marker represents.
            pub who: Pubkey,
            /// Which set (off-chain filter); the seed prefix encodes it on-chain.
            pub set: u8,
            pub bump: u8,
        }

        impl Membership {
            pub const SPACE: usize = 8 + 32 + 1 + 1;

            /// Populates a freshly `init`'d marker.
            pub fn grant(&mut self, who: Pubkey, set: u8, bump: u8) {
                self.who = who;
                self.set = set;
                self.bump = bump;
            }
        }
    };
}
