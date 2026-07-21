import { PublicKey } from "@solana/web3.js";

// Seed prefixes — must match crates/chronicle-std + the programs.
const AUTHED_SEED = Buffer.from("authed");
const TOLLED_SEED = Buffer.from("tolled");
const VERIFIER_SEED = Buffer.from("verifier");
const FACTORY_SEED = Buffer.from("factory");
const VAL_SEED = Buffer.from("val");
const KISSER_SEED = Buffer.from("kisser");
const ROUTE_SEED = Buffer.from("route");

/** The single global verifier config PDA — also the CPI signer for `poke`. */
export function verifierConfig(verifierId: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync([VERIFIER_SEED], verifierId)[0];
}

/** `[AUTHED_SEED, who]` marker under `programId` (the auth set). */
export function authedMarker(programId: PublicKey, who: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync(
    [AUTHED_SEED, who.toBuffer()],
    programId
  )[0];
}

/** `[TOLLED_SEED, who]` marker under the verifier (the global toll set). */
export function tolledMarker(verifierId: PublicKey, who: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync(
    [TOLLED_SEED, who.toBuffer()],
    verifierId
  )[0];
}

/** The val-consumer factory PDA. */
export function factory(valId: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync([FACTORY_SEED], valId)[0];
}

/** A child feed PDA, seeded by its factory `index` (u64 LE). */
export function valChild(valId: PublicKey, index: bigint | number): PublicKey {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64LE(BigInt(index));
  return PublicKey.findProgramAddressSync([VAL_SEED, buf], valId)[0];
}

/** A feed's route PDA under the router, seeded by its wat. */
export function route(routerId: PublicKey, wat: Uint8Array): PublicKey {
  return PublicKey.findProgramAddressSync(
    [ROUTE_SEED, Buffer.from(wat)],
    routerId
  )[0];
}

/** The kisser config PDA for a given verifier config. */
export function kisserConfig(
  kisserId: PublicKey,
  verifierConfig: PublicKey
): PublicKey {
  return PublicKey.findProgramAddressSync(
    [KISSER_SEED, verifierConfig.toBuffer()],
    kisserId
  )[0];
}
