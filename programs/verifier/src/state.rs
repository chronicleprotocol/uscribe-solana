use anchor_lang::prelude::*;

/// Number of validator slots, indexed by `id = address[0]` (the top byte).
pub const VALIDATOR_SLOTS: usize = 256;

/// The single, global config: the validator set and `bar`. Governance (`auth`)
/// and the reader whitelist (`toll`) are **not** stored here — they are unbounded
/// PDA-per-member sets (`chronicle_std::Membership`) owned by this program, at
/// `[AUTHED_SEED, who]` and `[TOLLED_SEED, who]`. Any program can CPI `verify`,
/// and consumers inherit the toll by checking those PDAs under this program.
///
/// `zero_copy` because the validator array (`256 * 20` bytes) would overflow the
/// BPF stack if deserialized. All fields are byte-aligned, so no padding.
#[account(zero_copy)]
#[repr(C)]
pub struct VerifierConfig {
    /// Validator addresses indexed by `id = address[0]`. Zero == empty slot.
    pub validators: [[u8; 20]; VALIDATOR_SLOTS],
    /// Signature threshold: distinct validators required for a valid message.
    pub bar: u8,
    pub bump: u8,
}

impl VerifierConfig {
    pub const SEED: &'static [u8] = b"verifier";
}
