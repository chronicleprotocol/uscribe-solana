/**
 * Governance routing: creates or retargets a feed's route by executing the
 * router's `init_route`/`set_target` through the Squads vault. This is the
 * route-change path on clusters where only the vault is authed on the router.
 *
 * Env:
 *   RPC_URL           default https://api.devnet.solana.com
 *   DEPLOYER_KEYPAIR  a multisig member's keypair file (1-of-1: the deployer)
 *   MULTISIG_ADDRESS  required: the Squads multisig account
 *   FEED              required: feed name, eg ETH/USD (wat = keccak256(name))
 *   STORE             required: the target ValStore address (base58)
 *
 * Run: MULTISIG_ADDRESS=… FEED=ETH/USD STORE=… npm run gov-route
 */
import * as anchor from "@coral-xyz/anchor";
import { LAMPORTS_PER_SOL, PublicKey, SystemProgram } from "@solana/web3.js";

import { watOf } from "./lib/chronicle";
import { makeEnv, programId, RPC_URL } from "./lib/env";
import { governanceExecute, loadGovernance } from "./lib/squads";

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const feed = process.env.FEED;
  if (!feed) throw new Error("FEED is required (eg ETH/USD)");
  const store = new PublicKey(process.env.STORE ?? "");
  const multisigPda = new PublicKey(process.env.MULTISIG_ADDRESS ?? "");

  const gov = await loadGovernance(connection, multisigPda, [deployer]);
  const routerId = programId("uscribe_val_router");
  const valId = programId("uscribe_val_consumer");
  const wat = watOf(feed);
  const [route] = PublicKey.findProgramAddressSync(
    [Buffer.from("route"), Buffer.from(wat)],
    routerId
  );
  // Retargets are gated on the router's own auth set; creations on the
  // target program's (the vault is authed on both, so either path works).
  const [routerCallerAuthed] = PublicKey.findProgramAddressSync(
    [Buffer.from("authed"), gov.vaultPda.toBuffer()],
    routerId
  );
  const [valCallerAuthed] = PublicKey.findProgramAddressSync(
    [Buffer.from("authed"), gov.vaultPda.toBuffer()],
    valId
  );

  console.log(`RPC:      ${RPC_URL}`);
  console.log(`feed:     ${feed}`);
  console.log(`route:    ${route.toBase58()}`);
  console.log(`target:   ${store.toBase58()} (program ${valId.toBase58()})`);
  console.log(`vault:    ${gov.vaultPda.toBase58()} (threshold ${gov.threshold}, timelock ${gov.timeLock}s)`);

  // The vault pays the route's rent inside the executed transaction.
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

  const exists = (await connection.getAccountInfo(route)) !== null;
  const ix = exists
    ? await env.router.methods
        .setTarget()
        .accountsPartial({
          route,
          targetProgram: valId,
          targetStore: store,
          authority: gov.vaultPda,
          callerAuthed: routerCallerAuthed,
        })
        .instruction()
    : await env.router.methods
        .initRoute(Array.from(wat), feed)
        .accountsPartial({
          route,
          targetProgram: valId,
          targetStore: store,
          authority: gov.vaultPda,
          callerAuthed: valCallerAuthed,
          systemProgram: anchor.web3.SystemProgram.programId,
        })
        .instruction();

  await governanceExecute(
    connection,
    deployer,
    gov,
    [ix],
    `${exists ? "set_target" : "init_route"}(${feed})`
  );
  console.log(`✓ route ${route.toBase58()} → ${store.toBase58()}`);
  console.log(`  add to the feed's chronicles config: "route": "${route.toBase58()}"`);
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
