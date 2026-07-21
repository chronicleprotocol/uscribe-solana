/**
 * Governance rely: adds an authed member to one of the uScribe programs by
 * executing `rely(who)` through the Squads vault (proposal → approvals →
 * timelock → execute). Use for auth changes on clusters where only the vault
 * is authed (eg seating a dev wallet on the router).
 *
 * Env:
 *   RPC_URL           default https://api.devnet.solana.com
 *   DEPLOYER_KEYPAIR  a multisig member's keypair file (1-of-1: the deployer)
 *   MULTISIG_ADDRESS  required: the Squads multisig account
 *   PROGRAM           required: verifier | uscribe_val_consumer | kisser | uscribe_val_router
 *   WHO               required: base58 pubkey to rely
 *
 * Run: MULTISIG_ADDRESS=… PROGRAM=uscribe_val_router WHO=… npm run gov-rely
 */
import * as anchor from "@coral-xyz/anchor";
import { LAMPORTS_PER_SOL, PublicKey, SystemProgram } from "@solana/web3.js";

import { makeEnv, programId, RPC_URL } from "./lib/env";
import * as pda from "./lib/pdas";
import { governanceExecute, loadGovernance } from "./lib/squads";

const PROGRAMS = ["verifier", "uscribe_val_consumer", "kisser", "uscribe_val_router"] as const;

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const program = process.env.PROGRAM;
  if (!program || !PROGRAMS.includes(program as (typeof PROGRAMS)[number])) {
    throw new Error(`PROGRAM must be one of: ${PROGRAMS.join(", ")}`);
  }
  const who = new PublicKey(process.env.WHO ?? "");
  const multisigPda = new PublicKey(process.env.MULTISIG_ADDRESS ?? "");

  const gov = await loadGovernance(connection, multisigPda, [deployer]);
  const pid = programId(program);
  const anchorProgram = {
    verifier: env.verifier,
    uscribe_val_consumer: env.val,
    kisser: env.kisser,
    uscribe_val_router: env.router,
  }[program]!;

  console.log(`RPC:      ${RPC_URL}`);
  console.log(`program:  ${program} (${pid.toBase58()})`);
  console.log(`rely:     ${who.toBase58()}`);
  console.log(`vault:    ${gov.vaultPda.toBase58()} (threshold ${gov.threshold}, timelock ${gov.timeLock}s)`);

  // The vault pays the new marker's rent inside the executed transaction.
  const vaultBalance = await connection.getBalance(gov.vaultPda);
  if (vaultBalance < 0.01 * LAMPORTS_PER_SOL) {
    console.log("  funding vault with 0.05 SOL for rent...");
    const tx = new anchor.web3.Transaction().add(
      SystemProgram.transfer({
        fromPubkey: deployer.publicKey,
        toPubkey: gov.vaultPda,
        lamports: 0.05 * LAMPORTS_PER_SOL,
      })
    );
    await anchor.web3.sendAndConfirmTransaction(connection, tx, [deployer]);
  }

  const ix = await anchorProgram.methods
    .rely(who)
    .accountsPartial({
      authority: gov.vaultPda,
      callerAuthed: pda.authedMarker(pid, gov.vaultPda),
      newMember: pda.authedMarker(pid, who),
      payer: gov.vaultPda,
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .instruction();

  await governanceExecute(connection, deployer, gov, [ix], `rely(${who.toBase58()}) on ${program}`);
  console.log(`✓ ${who.toBase58()} is now authed on ${program}`);
  console.log(`  remember to add it to the ${program} config's IAuth list in chronicles`);
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
