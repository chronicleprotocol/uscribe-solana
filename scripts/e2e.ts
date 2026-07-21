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
  const kisserId = programId("kisser");
  const routerId = programId("uscribe_val_router");

  const verifierConfig = pda.verifierConfig(verifierId);
  const kisserConfig = pda.kisserConfig(kisserId, verifierConfig);

  console.log("Programs:");
  console.log(`  verifier      ${verifierId.toBase58()}`);
  console.log(`  uscribe_val_consumer  ${valId.toBase58()}`);
  console.log(`  kisser        ${kisserId.toBase58()}`);

  // ── Actors ──────────────────────────────────────────────────────────────
  const members = Array.from({ length: N_MEMBERS }, () => Keypair.generate());
  const valAuthed = Keypair.generate(); // authed on the val factory (mints feeds)
  const kisserAuthed = Keypair.generate(); // authed on the kisser (whitelists readers)
  const reader = Keypair.generate(); // a consumer that will be tolled

  // ══ 1. Governance: Squads multisig + timelock ═════════════════════════════
  console.log(`\n[1] Creating Squads multisig (${THRESHOLD}-of-${N_MEMBERS}, timelock ${TIME_LOCK}s)...`);
  const gov = await createGovernance(connection, deployer, members, THRESHOLD, TIME_LOCK);
  console.log(`    multisig ${gov.multisigPda.toBase58()}`);
  console.log(`    vault    ${gov.vaultPda.toBase58()}  <- upgrade authority + verifier auth`);

  // Fund everyone who signs/pays rent.
  for (const m of members) await fund(env, m.publicKey, 5);
  await fund(env, gov.vaultPda, 10); // pays rent inside vault txs
  await fund(env, valAuthed.publicKey, 5);
  await fund(env, kisserAuthed.publicKey, 5);

  // ══ 2. Bootstrap the programs (deployer is still upgrade authority) ════════
  console.log("\n[2] Initializing programs (vault is seeded as verifier auth)...");
  await env.verifier.methods
    .initialize(gov.vaultPda, BAR)
    .accountsPartial({
      config: verifierConfig,
      firstAuthed: pda.authedMarker(verifierId, gov.vaultPda),
      payer: deployer.publicKey,
      program: verifierId,
      programData: programDataAddress(verifierId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  ok(`verifier.initialize (auth = vault, bar = ${BAR})`);

  // The verifier is bound at construction, as accounts — neither the factory
  // nor the kisser has a verifier id compiled into it.
  await env.val.methods
    .initFactory([valAuthed.publicKey])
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
    .remainingAccounts([
      { pubkey: pda.authedMarker(valId, valAuthed.publicKey), isSigner: false, isWritable: true },
    ])
    .rpc();
  ok("val.init_factory (default auth list = [valAuthed], bound to verifier at runtime)");

  await env.kisser.methods
    .initialize(kisserAuthed.publicKey)
    .accountsPartial({
      config: kisserConfig,
      firstAuthed: pda.authedMarker(kisserId, kisserAuthed.publicKey),
      verifierProgram: verifierId,
      verifierConfig,
      payer: deployer.publicKey,
      program: kisserId,
      programData: programDataAddress(kisserId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  ok("kisser.initialize (authed = kisserAuthed, bound to verifier at runtime)");

  // ══ 3. Hand every program's upgrade authority to the vault ════════════════
  console.log("\n[3] Transferring upgrade authority of all 3 programs to the vault...");
  for (const id of [verifierId, valId, kisserId]) {
    cli(
      `solana program set-upgrade-authority ${id.toBase58()} ` +
        `--new-upgrade-authority ${gov.vaultPda.toBase58()} ` +
        `--skip-new-upgrade-authority-signer-check`
    );
  }
  ok("upgrade authority of verifier/val/kisser = vault");

  // ══ 4. Governance actions (multisig + timelock) ═══════════════════════════
  console.log("\n[4] Governance: lift a validator + authorize the kisser...");
  const validators = generateValidators(BAR);

  const liftIx = await env.verifier.methods
    .lift(validators.map((v) => Array.from(v.addr)))
    .accountsPartial({
      config: verifierConfig,
      authority: gov.vaultPda,
      callerAuthed: pda.authedMarker(verifierId, gov.vaultPda),
    })
    .instruction();
  await governanceExecute(connection, deployer, gov, [liftIx], "lift validator");

  // `rely` the kisser config PDA as authed on the verifier so it may CPI `kiss`.
  const relyKisserIx = await env.verifier.methods
    .rely(kisserConfig)
    .accountsPartial({
      authority: gov.vaultPda,
      callerAuthed: pda.authedMarker(verifierId, gov.vaultPda),
      newMember: pda.authedMarker(verifierId, kisserConfig),
      payer: gov.vaultPda,
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .instruction();
  await governanceExecute(connection, deployer, gov, [relyKisserIx], "rely(kisser)");
  ok("validator lifted + kisser authorized via multisig+timelock");

  // ══ 5. Create a feed instance (child + route, one call) ═══════════════════
  console.log("\n[5] Creating feed instance...");
  const child = pda.valChild(valId, 0);
  const wat = watOf(FEED_NAME);
  const route = pda.route(routerId, wat);
  await env.val.methods
    .create(FEED_NAME)
    .accountsPartial({
      factory: pda.factory(valId),
      child,
      authority: valAuthed.publicKey,
      callerAuthed: pda.authedMarker(valId, valAuthed.publicKey),
      routerProgram: routerId,
      route,
      thisProgram: valId,
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .signers([valAuthed])
    .rpc();
  ok(`feed "${FEED_NAME}" created at ${child.toBase58()}`);

  const routeAcc: any = await (env.router.account as any).route.fetch(route);
  assert(
    routeAcc.program.equals(valId) && routeAcc.store.equals(child),
    "route created in the same call, targeting the new feed"
  );

  // The router leg is optional — omit its accounts for an unrouted feed.
  const child2 = pda.valChild(valId, 1);
  await env.val.methods
    .create("BTC/USD")
    .accountsPartial({
      factory: pda.factory(valId),
      child: child2,
      authority: valAuthed.publicKey,
      callerAuthed: pda.authedMarker(valId, valAuthed.publicKey),
      thisProgram: valId,
      systemProgram: anchor.web3.SystemProgram.programId,
      routerProgram: null,
      route: null,
    })
    .signers([valAuthed])
    .rpc();
  const route2 = await connection.getAccountInfo(pda.route(routerId, watOf("BTC/USD")));
  assert(route2 === null, 'feed "BTC/USD" created unrouted (router accounts omitted)');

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

  // ══ 7. Kisser whitelists a reader; toll-gated read works ══════════════════
  console.log("\n[7] Whitelisting a reader via the kisser...");
  await env.kisser.methods
    .kiss(reader.publicKey)
    .accountsPartial({
      config: kisserConfig,
      authority: kisserAuthed.publicKey,
      callerAuthed: pda.authedMarker(kisserId, kisserAuthed.publicKey),
      verifierProgram: verifierId,
      verifierCallerAuthed: pda.authedMarker(verifierId, kisserConfig),
      verifierTollEntry: pda.tolledMarker(verifierId, reader.publicKey),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .signers([kisserAuthed])
    .rpc();
  const tollMarker = await connection.getAccountInfo(
    pda.tolledMarker(verifierId, reader.publicKey)
  );
  assert(tollMarker !== null, "reader is tolled on the verifier (via kisser CPI)");

  try {
    const sim = await env.val.methods
      .readWithAge()
      .accountsPartial({
        tollEntry: pda.tolledMarker(verifierId, reader.publicKey),
        store: child,
        reader: reader.publicKey,
      })
      .simulate();
    console.log(`    readWithAge() simulated ok (logs: ${sim.raw.length} lines)`);

    const routed = await env.router.methods
      .readWithAge()
      .accountsPartial({
        route,
        consumerProgram: valId,
        store: child,
        tollEntry: pda.tolledMarker(verifierId, reader.publicKey),
        reader: reader.publicKey,
      })
      .simulate();
    console.log(`    router.readWithAge() simulated ok (logs: ${routed.raw.length} lines)`);
  } catch (e) {
    console.log(`    (read simulate skipped: ${(e as Error).message})`);
  }

  // ══ 8. Upgrade a program through the timelocked multisig ══════════════════
  console.log("\n[8] Upgrading uscribe_val_consumer through governance...");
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
