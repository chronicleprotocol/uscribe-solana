/**
 * Route management. Retargeting a live route flips every client, so it
 * executes `set_target` through the Squads vault (the retargeter). Minting a
 * new route (`create`) is a plain owner action signed by the deployer.
 *
 * Env:
 *   RPC_URL           default https://api.devnet.solana.com
 *   DEPLOYER_KEYPAIR  a multisig member's keypair file (1-of-1: the deployer)
 *   MULTISIG_ADDRESS  required: the Squads multisig account
 *   FEED              required: feed name, eg ETH/USD (wat = keccak256(name))
 *   STORE             required: the target ValStore address (base58)
 *   ROUTE_INDEX       retarget the existing route at (wat, index); omit to
 *                     mint a new route at the router factory's counter
 *
 * Run: MULTISIG_ADDRESS=… FEED=ETH/USD STORE=… npm run gov-route
 */
import * as anchor from "@coral-xyz/anchor";
import { LAMPORTS_PER_SOL, PublicKey, SystemProgram } from "@solana/web3.js";

import { watOf } from "./lib/chronicle";
import { makeEnv, programId, RPC_URL } from "./lib/env";
import * as pda from "./lib/pdas";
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
  // Both creation and retargeting are gated on the route factory's owner.
  const routerFactory = pda.routerFactory(routerId);
  const indexEnv = process.env.ROUTE_INDEX;
  const cfg: any = await (env.router.account as any).factory.fetch(routerFactory);
  const index = indexEnv !== undefined ? BigInt(indexEnv) : BigInt(cfg.count.toString());
  const exists = indexEnv !== undefined;

  const route = pda.route(routerId, wat, index);
  console.log(`RPC:      ${RPC_URL}`);
  console.log(`feed:     ${feed} (route index ${index})`);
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

  if (exists) {
    const ix = await env.router.methods
      .setTarget()
      .accountsPartial({
        factory: routerFactory,
        route,
        targetProgram: valId,
        targetStore: store,
        authority: gov.vaultPda,
      })
      .instruction();
    await governanceExecute(connection, deployer, gov, [ix], `set_target(${feed})`);
  } else {
    await env.router.methods
      .create(Array.from(wat))
      .accountsPartial({
        factory: routerFactory,
        route,
        targetProgram: valId,
        targetStore: store,
        authority: deployer.publicKey,
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
  }
  console.log(`✓ route ${route.toBase58()} → ${store.toBase58()}`);
  console.log(`  add to the feed's chronicles config: "route": "${route.toBase58()}"`);
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
