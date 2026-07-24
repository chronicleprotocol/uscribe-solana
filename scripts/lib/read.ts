import { Connection, PublicKey } from "@solana/web3.js";

import { route as routePda } from "./pdas";

/**
 * TS mirror of `sdk/val-reader` — the zero-CPI read path: follow the
 * feed's route PDA to the active store and parse the val/age prefix
 * (`wat [u8;32] ++ val u128 ++ age u64`, LE, after the 8-byte discriminator)
 * at fixed offsets.
 */

// Offsets — must match sdk/val-reader.
const WAT_OFFSET = 8;
const VAL_OFFSET = 40;
const AGE_OFFSET = 56;
const PREFIX_END = 64;

// Route layout: discriminator ++ wat ++ program ++ store ++ index ++ bump.
const ROUTE_PROGRAM_OFFSET = 40;
const ROUTE_STORE_OFFSET = 72;

export interface ValueAge {
  val: bigint;
  age: bigint;
}

/** Parses the val/age prefix from raw store data; throws if never poked. */
export function parseValAge(data: Buffer): ValueAge {
  if (data.length < PREFIX_END) throw new Error("not a val/age store");
  const val =
    data.readBigUInt64LE(VAL_OFFSET) +
    (data.readBigUInt64LE(VAL_OFFSET + 8) << 64n);
  const age = data.readBigUInt64LE(AGE_OFFSET);
  if (age === 0n) throw new Error("feed has no value yet");
  return { val, age };
}

/** The store's own wat (post-migration it may differ from the route's). */
export function parseWat(data: Buffer): Buffer {
  if (data.length < PREFIX_END) throw new Error("not a val/age store");
  return data.subarray(WAT_OFFSET, WAT_OFFSET + 32);
}

/** Follows the `(wat, index)` route to the active store and reads it — no program call. */
export async function readValAge(
  connection: Connection,
  routerId: PublicKey,
  wat: Uint8Array,
  index: bigint | number
): Promise<ValueAge & { program: PublicKey; store: PublicKey }> {
  const route = routePda(routerId, wat, index);
  const routeInfo = await connection.getAccountInfo(route);
  if (!routeInfo) throw new Error(`no route at ${route.toBase58()}`);
  const program = new PublicKey(
    routeInfo.data.subarray(ROUTE_PROGRAM_OFFSET, ROUTE_PROGRAM_OFFSET + 32)
  );
  const store = new PublicKey(
    routeInfo.data.subarray(ROUTE_STORE_OFFSET, ROUTE_STORE_OFFSET + 32)
  );

  const storeInfo = await connection.getAccountInfo(store);
  if (!storeInfo) throw new Error(`routed store ${store.toBase58()} missing`);
  if (!storeInfo.owner.equals(program))
    throw new Error("routed store is not owned by the routed program");
  return { ...parseValAge(storeInfo.data), program, store };
}
