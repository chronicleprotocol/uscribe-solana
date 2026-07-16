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
 * payload ++ proofURI))`. `payload` here is the *signed* payload — i.e.
 * `age_be(8) ++ value_payload`, exactly as the verifier reassembles it in `poke`.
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
  const innerHash = keccak_256(inner);

  const outer = Buffer.concat([
    Buffer.from("\x19Chronicle Signed Message:\n32", "binary"),
    Buffer.from(innerHash),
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

function addressOf(priv: Uint8Array): Uint8Array {
  const pub = secp256k1.getPublicKey(priv, false); // 65 bytes: 0x04 || X || Y
  return keccak_256(pub.slice(1)).slice(12);
}

/**
 * Generates `count` validators with **distinct top bytes** (`addr[0]`), since the
 * verifier indexes its registry by `id = addr[0]` (one validator per slot).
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
  const sig = secp256k1.sign(digest, priv); // lowS by default, canonical
  return {
    v: 27 + sig.recovery,
    r: Array.from(numberTo32(sig.r)),
    s: Array.from(numberTo32(sig.s)),
  };
}

/** Big-endian u128 as 16 bytes — the val consumer's value payload encoding. */
export function u128BE(value: bigint): Buffer {
  const buf = Buffer.alloc(16);
  let v = value;
  for (let i = 15; i >= 0; i--) {
    buf[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  if (v !== 0n) throw new Error("value exceeds u128");
  return buf;
}

/** Big-endian u64 as 8 bytes — the signed `age` prefix. */
export function u64BE(value: bigint): Buffer {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64BE(value);
  return buf;
}

function numberTo32(x: bigint): Uint8Array {
  const buf = new Uint8Array(32);
  for (let i = 31; i >= 0; i--) {
    buf[i] = Number(x & 0xffn);
    x >>= 8n;
  }
  return buf;
}
