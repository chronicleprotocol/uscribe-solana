import {
  PublicKey,
  SYSVAR_CLOCK_PUBKEY,
  SYSVAR_RENT_PUBKEY,
  TransactionInstruction,
} from "@solana/web3.js";
import { BPF_LOADER_UPGRADEABLE, programDataAddress } from "./env";

/**
 * Builds a BPF Upgradeable Loader `Upgrade` instruction (enum variant 3).
 * Replaces `program`'s code with `buffer`'s, signed by `authority` (here the
 * Squads vault). Excess lamports go to `spill`.
 *
 * Account order is fixed by the loader:
 *   0 programdata (w), 1 program (w), 2 buffer (w), 3 spill (w),
 *   4 rent sysvar, 5 clock sysvar, 6 authority (signer)
 */
export function upgradeInstruction(
  program: PublicKey,
  buffer: PublicKey,
  spill: PublicKey,
  authority: PublicKey
): TransactionInstruction {
  return new TransactionInstruction({
    programId: BPF_LOADER_UPGRADEABLE,
    keys: [
      { pubkey: programDataAddress(program), isSigner: false, isWritable: true },
      { pubkey: program, isSigner: false, isWritable: true },
      { pubkey: buffer, isSigner: false, isWritable: true },
      { pubkey: spill, isSigner: false, isWritable: true },
      { pubkey: SYSVAR_RENT_PUBKEY, isSigner: false, isWritable: false },
      { pubkey: SYSVAR_CLOCK_PUBKEY, isSigner: false, isWritable: false },
      { pubkey: authority, isSigner: true, isWritable: false },
    ],
    data: Buffer.from([3, 0, 0, 0]), // u32 LE = Upgrade
  });
}

/** The slot at which a program's ProgramData was last deployed (proves an upgrade). */
export async function lastDeployedSlot(
  connection: import("@solana/web3.js").Connection,
  program: PublicKey
): Promise<bigint> {
  const info = await connection.getAccountInfo(programDataAddress(program));
  if (!info) throw new Error("ProgramData not found");
  // ProgramData layout: [u32 enum=3][u64 slot][option<pubkey> authority]...
  return info.data.readBigUInt64LE(4);
}
