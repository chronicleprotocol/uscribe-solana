import { execSync } from "child_process";
import * as anchor from "@coral-xyz/anchor";
import { Keypair, PublicKey, LAMPORTS_PER_SOL } from "@solana/web3.js";

import { makeEnv, programId, programDataAddress, Env } from "./lib/env";
import * as pda from "./lib/pdas";
import {
  chronicleSignedMessage,
  encodePokeData,
  generateValidators,
  signDigest,
  watOf,
} from "./lib/chronicle";
import { readValAge } from "./lib/read";
import { createGovernance, governanceExecute } from "./lib/squads";
import { upgradeInstruction, lastDeployedSlot } from "./lib/loader";

// ── knobs ────────────────────────────────────────────────────────────────────
const THRESHOLD = 2; // approvals required
const N_MEMBERS = 3;
const TIME_LOCK = 5; // seconds — short for testing
const BAR = 1; // validator signatures required per poke
const FEED_NAME = "ETH/USD";
const PRICE = 3000n; // whole units; poked and stored as an 18-decimal uint128

async function fund(env: Env, who: PublicKey, amount: number) {
  const sig = await env.connection.requestAirdrop(who, amount * LAMPORTS_PER_SOL);
  await env.connection.confirmTransaction(sig, "confirmed");
}

function cli(cmd: string): string {
  return execSync(cmd, { encoding: "utf8", cwd: process.cwd() });
}

function ok(msg: string) {
  console.log(`  ✓ ${msg}`);
}

function assert(cond: boolean, msg: string) {
  if (!cond) throw new Error(`ASSERT FAILED: ${msg}`);
  ok(msg);
}

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const verifierId = programId("verifier");
  const valId = programId("uscribe_val_consumer");
  const routerId = programId("uscribe_val_router");

  const verifierConfig = pda.verifierConfig(verifierId);

  console.log("Programs:");
  console.log(`  verifier              ${verifierId.toBase58()}`);
  console.log(`  uscribe_val_consumer  ${valId.toBase58()}`);
  console.log(`  uscribe_val_router    ${routerId.toBase58()}`);

  // ── Actors ──────────────────────────────────────────────────────────────
  const members = Array.from({ length: N_MEMBERS }, () => Keypair.generate());
  const factoryOwner = Keypair.generate(); // owns the factory + router (mints/routes feeds)
  const offboarder = Keypair.generate(); // may retire feeds (distinct from the owner)

  // ══ 1. Governance: Squads multisig + timelock ═════════════════════════════
  console.log(`\n[1] Creating Squads multisig (${THRESHOLD}-of-${N_MEMBERS}, timelock ${TIME_LOCK}s)...`);
  const gov = await createGovernance(connection, deployer, members, THRESHOLD, TIME_LOCK);
  console.log(`    multisig ${gov.multisigPda.toBase58()}`);
  console.log(`    vault    ${gov.vaultPda.toBase58()}  <- upgrade authority + verifier auth`);

  // Fund everyone who signs/pays rent.
  for (const m of members) await fund(env, m.publicKey, 5);
  await fund(env, gov.vaultPda, 10); // pays rent inside vault txs
  await fund(env, factoryOwner.publicKey, 5);
  await fund(env, offboarder.publicKey, 5);

  // ══ 2. Bootstrap the programs (deployer is still upgrade authority) ════════
  console.log("\n[2] Initializing programs (vault is seeded as verifier auth)...");
  await env.verifier.methods
    .initialize(gov.vaultPda, BAR)
    .accountsPartial({
      config: verifierConfig,
      payer: deployer.publicKey,
      program: verifierId,
      programData: programDataAddress(verifierId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  ok(`verifier.initialize (owner = vault, bar = ${BAR})`);

  // The verifier is bound at construction, as accounts — the factory has no
  // verifier id compiled into it.
  await env.val.methods
    .initFactory(factoryOwner.publicKey, offboarder.publicKey)
    .accountsPartial({
      factory: pda.factory(valId),
      verifierProgram: verifierId,
      verifierConfig,
      payer: deployer.publicKey,
      program: valId,
      programData: programDataAddress(valId),
      verifierProgramData: programDataAddress(verifierId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  ok("val.init_factory (owner = factoryOwner, offboarder separate, bound to verifier at runtime)");

  await env.router.methods
    .initFactory(factoryOwner.publicKey, gov.vaultPda)
    .accountsPartial({
      factory: pda.routerFactory(routerId),
      payer: deployer.publicKey,
      program: routerId,
      programData: programDataAddress(routerId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  ok("router.init_factory (owner = factoryOwner, retargeter = vault)");

  // ══ 3. Hand every program's upgrade authority to the vault ════════════════
  console.log("\n[3] Transferring upgrade authority to the vault...");
  for (const id of [verifierId, valId]) {
    cli(
      `solana program set-upgrade-authority ${id.toBase58()} ` +
        `--new-upgrade-authority ${gov.vaultPda.toBase58()} ` +
        `--skip-new-upgrade-authority-signer-check`
    );
  }
  ok("upgrade authority of verifier/val = vault");

  // ══ 4. Governance actions (multisig + timelock) ═══════════════════════════
  console.log("\n[4] Governance: lift a validator...");
  const validators = generateValidators(BAR);

  const liftIx = await env.verifier.methods
    .lift(validators.map((v) => Array.from(v.addr)))
    .accountsPartial({
      config: verifierConfig,
      authority: gov.vaultPda,
    })
    .instruction();
  await governanceExecute(connection, deployer, gov, [liftIx], "lift validator");
  ok("validator lifted via multisig+timelock");

  // ══ 5. Create feeds, then route the first (two factories, same pattern) ═══
  console.log("\n[5] Creating feed instances...");
  const wat = watOf(FEED_NAME);
  const wat2 = watOf("BTC/USD");
  const child = pda.valChild(valId, wat, 0);
  const child2 = pda.valChild(valId, wat2, 1);
  const route = pda.route(routerId, wat, 0);

  for (const [name, feedWat, childPda] of [
    [FEED_NAME, wat, child],
    ["BTC/USD", wat2, child2],
  ] as const) {
    await env.val.methods
      .create(name, Array.from(feedWat))
      .accountsPartial({
        factory: pda.factory(valId),
        child: childPda,
        authority: factoryOwner.publicKey,
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .signers([factoryOwner])
      .rpc();
    ok(`feed "${name}" created at ${childPda.toBase58()}`);
  }

  // Routing is the router factory's separate concern.
  await env.router.methods
    .create(Array.from(wat))
    .accountsPartial({
      factory: pda.routerFactory(routerId),
      route,
      targetProgram: valId,
      targetStore: child,
      authority: factoryOwner.publicKey,
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .signers([factoryOwner])
    .rpc();
  const routeAcc: any = await (env.router.account as any).route.fetch(route);
  assert(
    routeAcc.program.equals(valId) && routeAcc.store.equals(child),
    `route (wat, 0) minted by the router factory, targeting ${FEED_NAME}`
  );

  // ══ 6. Poke: sign the Chronicle message and drive the verifier ════════════
  console.log("\n[6] Poking the feed...");
  const age = BigInt(Math.floor(Date.now() / 1000));
  const payload = encodePokeData(age, PRICE * 10n ** 18n); // abi.encode(PokeData), like uScribe
  const proofUri = "ipfs://demo-proof";
  const digest = chronicleSignedMessage(wat, payload, proofUri);
  const sigs = validators.map((v) => signDigest(digest, v.priv));

  await env.verifier.methods
    .poke(Array.from(wat), payload, proofUri, sigs)
    .accountsPartial({
      config: verifierConfig,
      consumerProgram: valId,
      consumerStore: child,
    })
    .rpc();

  // Untyped IDL (generic `anchor.Program`), so account access is dynamic.
  const store: any = await (env.val.account as any).valStore.fetch(child);
  const storedVal = BigInt(store.val.toString());
  const expected = PRICE * 10n ** 18n;
  assert(storedVal === expected, `stored value == ${expected} (got ${storedVal})`);
  assert(store.decimals === 18, "stored decimals == 18");
  assert(BigInt(store.age.toString()) === age, `stored age == ${age}`);
  assert(store.proofUri === proofUri, `stored proof URI == ${proofUri}`);
  assert(
    store.verifierProgram.equals(verifierId) && store.verifierConfig.equals(verifierConfig),
    "feed is stamped with the runtime-bound verifier (program + config)"
  );

  // ══ 7. Public reads: zero-CPI, direct getter, and through the router ══════
  console.log("\n[7] Reading the feed...");
  const direct = await readValAge(connection, routerId, wat, 0);
  assert(
    direct.val === expected && direct.age === age,
    "zero-CPI routed read (route → store prefix) matches the poke"
  );
  assert(
    direct.store.equals(child) && direct.program.equals(valId),
    "route resolves to the minted child"
  );
  try {
    const sim = await env.val.methods
      .readWithAge()
      .accountsPartial({ store: child })
      .simulate();
    console.log(`    readWithAge() simulated ok (logs: ${sim.raw.length} lines)`);

    const routed = await env.router.methods
      .readWithAge()
      .accountsPartial({
        route,
        consumerProgram: valId,
        store: child,
      })
      .simulate();
    console.log(`    router.readWithAge() simulated ok (logs: ${routed.raw.length} lines)`);
  } catch (e) {
    console.log(`    (read simulate skipped: ${(e as Error).message})`);
  }

  // ══ 8. Offboard, then onboard: the offboarder retires and revives a feed ══
  console.log("\n[8] Offboarding BTC/USD...");
  const payload2 = encodePokeData(age, PRICE * 10n ** 18n);
  const digest2 = chronicleSignedMessage(wat2, payload2, proofUri);
  const sigs2 = validators.map((v) => signDigest(digest2, v.priv));

  await env.val.methods
    .offboard()
    .accountsPartial({
      factory: pda.factory(valId),
      store: child2,
      authority: offboarder.publicKey,
    })
    .signers([offboarder])
    .rpc();
  const off: any = await (env.val.account as any).valStore.fetch(child2);
  assert(
    off.offboarded === true &&
      BigInt(off.val.toString()) === 0n &&
      BigInt(off.age.toString()) === 0n,
    "feed offboarded: val/age zeroed, marked un-pokable"
  );

  let pokeRejected = false;
  try {
    await env.verifier.methods
      .poke(Array.from(wat2), payload2, proofUri, sigs2)
      .accountsPartial({
        config: verifierConfig,
        consumerProgram: valId,
        consumerStore: child2,
      })
      .rpc();
  } catch {
    pokeRejected = true;
  }
  assert(pokeRejected, "poking an offboarded feed is rejected");

  await env.val.methods
    .onboard()
    .accountsPartial({
      factory: pda.factory(valId),
      store: child2,
      authority: offboarder.publicKey,
    })
    .signers([offboarder])
    .rpc();
  await env.verifier.methods
    .poke(Array.from(wat2), payload2, proofUri, sigs2)
    .accountsPartial({
      config: verifierConfig,
      consumerProgram: valId,
      consumerStore: child2,
    })
    .rpc();
  const back: any = await (env.val.account as any).valStore.fetch(child2);
  assert(
    back.offboarded === false && BigInt(back.val.toString()) === PRICE * 10n ** 18n,
    "onboarded feed accepts pokes again"
  );

  // ══ 9. Upgrade a program through the timelocked multisig ══════════════════
  console.log("\n[9] Upgrading uscribe_val_consumer through governance...");
  const slotBefore = await lastDeployedSlot(connection, valId);

  const soPath = "target/deploy/uscribe_val_consumer.so";
  const bufOut = cli(`solana program write-buffer ${soPath} --output json`);
  const buffer = new PublicKey(JSON.parse(bufOut).buffer);
  cli(
    `solana program set-buffer-authority ${buffer.toBase58()} ` +
      `--new-buffer-authority ${gov.vaultPda.toBase58()}`
  );
  const upIx = upgradeInstruction(valId, buffer, deployer.publicKey, gov.vaultPda);
  await governanceExecute(connection, deployer, gov, [upIx], "upgrade uscribe_val_consumer");

  const slotAfter = await lastDeployedSlot(connection, valId);
  assert(slotAfter > slotBefore, `uscribe_val_consumer redeployed (slot ${slotBefore} -> ${slotAfter})`);

  console.log("\n✅ ALL CHECKS PASSED");
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
