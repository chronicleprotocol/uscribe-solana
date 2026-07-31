import { secp256k1 } from "@noble/curves/secp256k1";
import { keccak_256 } from "@noble/hashes/sha3";

/**
 * TS mirror of `crates/consumer-interface`'s Chronicle Signed Message + the
 * verifier's EVM-style ECDSA validator model. Kept byte-identical so signatures
 * produced here verify on-chain via `secp256k1_recover`.
 */

/** The "ECDSA" scheme tag, right-padded to 32 bytes (Solidity `bytes32`). */
export function schemeEcdsa(): Buffer {
  const s = Buffer.alloc(32);
  Buffer.from("ECDSA").copy(s, 0);
  return s;
}

/**
 * `keccak256("\x19Chronicle Signed Message:\n32" ++ keccak256(scheme ++ wat ++
 * payload ++ proofURI))`. `payload` is covered byte-for-byte — for the val
 * consumer it is `abi.encode(PokeData)` (see `encodePokeData`).
 */
export function chronicleSignedMessage(
  wat: Uint8Array,
  payload: Uint8Array,
  proofUri: string
): Uint8Array {
  const inner = Buffer.concat([
    schemeEcdsa(),
    Buffer.from(wat),
    Buffer.from(payload),
    Buffer.from(proofUri, "utf8"),
  ]);
  const outer = Buffer.concat([
    Buffer.from("\x19Chronicle Signed Message:\n32", "binary"),
    Buffer.from(keccak_256(inner)),
  ]);
  return keccak_256(outer);
}

/** `wat = keccak256(name)` — matches the val consumer's `create`. */
export function watOf(name: string): Uint8Array {
  return keccak_256(Buffer.from(name, "utf8"));
}

export interface Validator {
  priv: Uint8Array;
  /** 20-byte EVM-style address = keccak256(pubkey)[12..]. */
  addr: Uint8Array;
}

/** 20-byte EVM-style address of a private key's public key. */
export function addressOf(priv: Uint8Array): Uint8Array {
  const pub = secp256k1.getPublicKey(priv, false); // 65 bytes: 0x04 || X || Y
  return keccak_256(pub.slice(1)).slice(12);
}

/**
 * Generates `count` validators with distinct top bytes (`addr[0]`), since the
 * verifier registry is indexed by `id = addr[0]` (one validator per slot).
 */
export function generateValidators(count: number): Validator[] {
  const out: Validator[] = [];
  const usedIds = new Set<number>();
  while (out.length < count) {
    const priv = secp256k1.utils.randomPrivateKey();
    const addr = addressOf(priv);
    if (usedIds.has(addr[0])) continue;
    usedIds.add(addr[0]);
    out.push({ priv, addr });
  }
  return out;
}

export interface EcdsaSig {
  v: number;
  r: number[];
  s: number[];
}

/** Signs a 32-byte digest raw (secp256k1, no extra hashing), EVM `v = 27|28`. */
export function signDigest(digest: Uint8Array, priv: Uint8Array): EcdsaSig {
  const sig = secp256k1.sign(digest, priv); // low-s, canonical
  const raw = sig.toCompactRawBytes(); // r ‖ s
  return {
    v: 27 + sig.recovery,
    r: Array.from(raw.slice(0, 32)),
    s: Array.from(raw.slice(32)),
  };
}

/** A value left-padded to a 32-byte big-endian word (Solidity abi encoding). */
function abiWord(value: bigint): Buffer {
  if (value < 0n || value >= 1n << 256n) throw new Error("value exceeds a word");
  const buf = Buffer.alloc(32);
  for (let i = 0; i < 4; i++) {
    buf.writeBigUInt64BE((value >> BigInt(64 * (3 - i))) & 0xffffffffffffffffn, i * 8);
  }
  return buf;
}

/**
 * `abi.encode(PokeData { uint48 age, uint128 val })` — uScribe's poked payload,
 * two left-padded 32-byte words. `val` is 18-decimal.
 */
export function encodePokeData(age: bigint, val: bigint): Buffer {
  if (age >= 1n << 48n) throw new Error("age exceeds uint48");
  if (val >= 1n << 128n) throw new Error("val exceeds uint128");
  return Buffer.concat([abiWord(age), abiWord(val)]);
}
