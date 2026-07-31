import * as anchor from "@coral-xyz/anchor";
import {
  ComputeBudgetProgram,
  Keypair,
  PublicKey,
  Transaction,
} from "@solana/web3.js";

import { Env } from "./env";
import * as pda from "./pdas";
import { EcdsaSig } from "./chronicle";

/** Signatures per accumulate instruction — 65 bytes each against the 1232-byte cap. */
const SIGS_PER_TX = 10;

/**
 * Pokes a consumer through the verifier's scratch flow. Small bars batch
 * `open + accumulate + finalize` into one atomic transaction; larger ones
 * spill the accumulate step across extra transactions first.
 */
export async function poke(
  env: Env,
  opts: {
    verifierId: PublicKey;
    consumerProgram: PublicKey;
    consumerStore: PublicKey;
    wat: Uint8Array;
    payload: Buffer;
    proofUri: string;
    digest: Uint8Array;
    sigs: EcdsaSig[];
    opener?: Keypair;
  }
): Promise<void> {
  const opener = opts.opener ?? env.deployer;
  const config = pda.verifierConfig(opts.verifierId);
  const scratch = pda.pokeScratch(opts.verifierId, opts.digest, opener.publicKey);

  const open = await env.verifier.methods
    .openPokeScratch(Array.from(opts.digest))
    .accountsPartial({
      config,
      scratch,
      payer: opener.publicKey,
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .instruction();

  const batches: anchor.web3.TransactionInstruction[] = [];
  for (let i = 0; i < opts.sigs.length; i += SIGS_PER_TX) {
    batches.push(
      await env.verifier.methods
        .accumulatePokeScratch(opts.sigs.slice(i, i + SIGS_PER_TX))
        .accountsPartial({ config, scratch, payer: opener.publicKey })
        .instruction()
    );
  }

  const finalize = await env.verifier.methods
    .finalizePokeScratch(Array.from(opts.wat), opts.payload, opts.proofUri)
    .accountsPartial({
      config,
      scratch,
      payer: opener.publicKey,
      consumerProgram: opts.consumerProgram,
      consumerStore: opts.consumerStore,
    })
    .instruction();

  const cu = ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 });
  const send = (ixs: anchor.web3.TransactionInstruction[]) =>
    anchor.web3.sendAndConfirmTransaction(
      env.connection,
      new Transaction().add(...ixs),
      [opener],
      { commitment: "confirmed" }
    );

  if (batches.length <= 1) {
    // The common case: the whole poke is one atomic transaction.
    await send([cu, open, ...batches, finalize]);
    return;
  }
  await send([cu, open, batches[0]]);
  for (const batch of batches.slice(1)) await send([cu, batch]);
  await send([cu, finalize]);
}
