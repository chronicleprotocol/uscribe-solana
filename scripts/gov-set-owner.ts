/**
 * Governance ownership transfer: executes a program's `set_owner(new_owner)`
 * through the Squads vault (proposal → approvals → timelock → execute). Use on
 * clusters where the vault is the current owner.
 *
 * Env:
 *   RPC_URL           default https://api.devnet.solana.com
 *   DEPLOYER_KEYPAIR  a multisig member's keypair file (1-of-1: the deployer)
 *   MULTISIG_ADDRESS  required: the Squads multisig account
 *   PROGRAM           required: verifier | uscribe_val_consumer | uscribe_val_router
 *   NEW_OWNER         required: base58 pubkey of the new owner
 *
 * Run: MULTISIG_ADDRESS=… PROGRAM=uscribe_val_router NEW_OWNER=… npm run gov-set-owner
 */
import { PublicKey } from "@solana/web3.js";

import { makeEnv, programId, RPC_URL } from "./lib/env";
import * as pda from "./lib/pdas";
import { governanceExecute, loadGovernance } from "./lib/squads";

const PROGRAMS = ["verifier", "uscribe_val_consumer", "uscribe_val_router"] as const;

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const program = process.env.PROGRAM;
  if (!program || !PROGRAMS.includes(program as (typeof PROGRAMS)[number])) {
    throw new Error(`PROGRAM must be one of: ${PROGRAMS.join(", ")}`);
  }
  const newOwner = new PublicKey(process.env.NEW_OWNER ?? "");
  const multisigPda = new PublicKey(process.env.MULTISIG_ADDRESS ?? "");

  const gov = await loadGovernance(connection, multisigPda, [deployer]);
  const pid = programId(program);

  console.log(`RPC:      ${RPC_URL}`);
  console.log(`program:  ${program} (${pid.toBase58()})`);
  console.log(`newOwner: ${newOwner.toBase58()}`);
  console.log(`vault:    ${gov.vaultPda.toBase58()} (threshold ${gov.threshold}, timelock ${gov.timeLock}s)`);

  // Each program keeps its owner in its singleton config account.
  const accounts = {
    verifier: { config: pda.verifierConfig(pid), authority: gov.vaultPda },
    uscribe_val_consumer: { factory: pda.factory(pid), authority: gov.vaultPda },
    uscribe_val_router: { factory: pda.routerFactory(pid), authority: gov.vaultPda },
  }[program]!;
  const anchorProgram = {
    verifier: env.verifier,
    uscribe_val_consumer: env.val,
    uscribe_val_router: env.router,
  }[program]!;

  const ix = await anchorProgram.methods
    .setOwner(newOwner)
    .accountsPartial(accounts)
    .instruction();

  await governanceExecute(
    connection,
    deployer,
    gov,
    [ix],
    `set_owner(${newOwner.toBase58()}) on ${program}`
  );
  console.log(`✓ ${program} owner is now ${newOwner.toBase58()}`);
  console.log(`  remember to update the ${program} config's owner in chronicles`);
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
