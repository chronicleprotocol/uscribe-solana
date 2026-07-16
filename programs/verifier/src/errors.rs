use anchor_lang::prelude::*;

/// Verifier errors. Auth failures live in `chronicle_std`.
#[error_code]
pub enum VerifierError {
    #[msg("bar must be non-zero")]
    InvalidBar,

    #[msg("Validator address is zero")]
    ZeroValidator,

    #[msg("Validator id slot already taken by a different address")]
    ValidatorSlotTaken,

    // -- Verification errors --
    #[msg("Number of signatures does not equal bar")]
    BarNotReached,

    #[msg("A validator signed more than once")]
    DoubleSigningAttempted,

    #[msg("Signature invalid or signer not a validator")]
    SignatureInvalid,

    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
}
