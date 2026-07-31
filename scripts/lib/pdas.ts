import { PublicKey } from "@solana/web3.js";

// Seed prefixes — must match the programs.
const VERIFIER_SEED = Buffer.from("verifier");
const FACTORY_SEED = Buffer.from("factory");
const VAL_SEED = Buffer.from("val");
const ROUTE_SEED = Buffer.from("route");
const SCRATCH_SEED = Buffer.from("scratch");

/** The single global verifier config PDA — also the CPI signer for `poke`. */
export function verifierConfig(verifierId: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync([VERIFIER_SEED], verifierId)[0];
}

/** The val-consumer factory PDA. */
export function factory(valId: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync([FACTORY_SEED], valId)[0];
}

/** A child feed PDA at `["val", index]` (index u64 LE). */
export function valChild(valId: PublicKey, index: bigint | number): PublicKey {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64LE(BigInt(index));
  return PublicKey.findProgramAddressSync([VAL_SEED, buf], valId)[0];
}

/** The router's route-factory PDA (holds the shared route owner + counter). */
export function routerFactory(routerId: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync([FACTORY_SEED], routerId)[0];
}

/** A route PDA at `["route", index]` (index u64 LE). */
export function route(routerId: PublicKey, index: bigint | number): PublicKey {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64LE(BigInt(index));
  return PublicKey.findProgramAddressSync([ROUTE_SEED, buf], routerId)[0];
}


/** A poke scratch PDA at `["scratch", digest, opener]`. */
export function pokeScratch(
  verifierId: PublicKey,
  digest: Uint8Array,
  opener: PublicKey
): PublicKey {
  return PublicKey.findProgramAddressSync(
    [SCRATCH_SEED, Buffer.from(digest), opener.toBuffer()],
    verifierId
  )[0];
}
