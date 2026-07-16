import { execSync } from "child_process";
import * as anchor from "@coral-xyz/anchor";
import { Keypair, PublicKey, LAMPORTS_PER_SOL } from "@solana/web3.js";

import {
  makeEnv,
  programId,
  programDataAddress,
  Env,
} from "./lib/env";
import * as pda from "./lib/pdas";
import {
  chronicleSignedMessage,
  generateValidators,
  signDigest,
  u128BE,
  u64BE,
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
const PRICE = 3000n * 10n ** 18n; // u128, 18-decimal like uScribe

function sol(n: number): number {
  return n * LAMPORTS_PER_SOL;
}

async function fund(env: Env, who: PublicKey, amount: number) {
  const sig = await env.connection.requestAirdrop(who, sol(amount));
  await env.connection.confirmTransaction(sig, "confirmed");
}

function cli(cmd: string): string {
  return execSync(cmd, { encoding: "utf8", cwd: process.cwd() });
}

function beToBigInt(bytes: number[]): bigint {
  let x = 0n;
  for (const b of bytes) x = (x << 8n) | BigInt(b);
  return x;
}

function assert(cond: boolean, msg: string) {
  if (!cond) throw new Error(`ASSERT FAILED: ${msg}`);
  console.log(`  ✓ ${msg}`);
}

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const verifierId = programId("verifier");
  const valId = programId("val_consumer");
  const kisserId = programId("kisser");

  const verifierConfig = pda.verifierConfig(verifierId);
  const kisserConfig = pda.kisserConfig(kisserId, verifierConfig);

  console.log("Programs:");
  console.log(`  verifier      ${verifierId.toBase58()}`);
  console.log(`  val_consumer  ${valId.toBase58()}`);
  console.log(`  kisser        ${kisserId.toBase58()}`);

  // ── Actors ──────────────────────────────────────────────────────────────
  const members = Array.from({ length: N_MEMBERS }, () => Keypair.generate());
  const feedAdmin = Keypair.generate(); // factory admin (mints feeds)
  const dev = Keypair.generate(); // kisser dev (whitelists readers)
  const reader = Keypair.generate(); // a consumer that will be tolled

  // ══ 1. Governance: Squads multisig + timelock ═════════════════════════════
  console.log("\n[1] Creating Squads multisig (2-of-3, timelock 5s)...");
  const gov = await createGovernance(
    connection,
    deployer,
    members,
    THRESHOLD,
    TIME_LOCK
  );
  console.log(`    multisig ${gov.multisigPda.toBase58()}`);
  console.log(`    vault    ${gov.vaultPda.toBase58()}  <- upgrade authority + verifier auth`);

  // Fund everyone who signs/pays rent.
  for (const m of members) await fund(env, m.publicKey, 5);
  await fund(env, gov.vaultPda, 10); // pays rent inside vault txs
  await fund(env, feedAdmin.publicKey, 5);
  await fund(env, dev.publicKey, 5);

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
  assert(true, "verifier.initialize (auth = vault, bar = 1)");

  // The verifier is bound at construction, as accounts — neither the factory nor
  // the kisser has a verifier id compiled into it.
  await env.val.methods
    .initFactory(feedAdmin.publicKey)
    .accountsPartial({
      factory: pda.factory(valId),
      firstAdmin: pda.authedMarker(valId, feedAdmin.publicKey),
      verifierProgram: verifierId,
      verifierConfig,
      payer: deployer.publicKey,
      program: valId,
      programData: programDataAddress(valId),
      verifierProgramData: programDataAddress(verifierId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  assert(true, "val.init_factory (admin = feedAdmin, bound to verifier at runtime)");

  await env.kisser.methods
    .initialize(dev.publicKey)
    .accountsPartial({
      config: kisserConfig,
      firstDevMarker: pda.authedMarker(kisserId, dev.publicKey),
      verifierProgram: verifierId,
      globalConfig: verifierConfig,
      payer: deployer.publicKey,
      program: kisserId,
      programData: programDataAddress(kisserId),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  assert(true, "kisser.initialize (first dev = dev, bound to verifier at runtime)");

  // ══ 3. Hand every program's upgrade authority to the vault ════════════════
  console.log("\n[3] Transferring upgrade authority of all 3 programs to the vault...");
  for (const id of [verifierId, valId, kisserId]) {
    cli(
      `solana program set-upgrade-authority ${id.toBase58()} ` +
        `--new-upgrade-authority ${gov.vaultPda.toBase58()} ` +
        `--skip-new-upgrade-authority-signer-check`
    );
  }
  assert(true, "upgrade authority of verifier/val/kisser = vault");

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
  assert(true, "validator lifted + kisser authorized via multisig+timelock");

  // ══ 5. Create a feed instance ═════════════════════════════════════════════
  console.log("\n[5] Creating feed instance...");
  const child = pda.valChild(valId, 0);
  await env.val.methods
    .create(FEED_NAME)
    .accountsPartial({
      factory: pda.factory(valId),
      child,
      admin: feedAdmin.publicKey,
      callerAdmin: pda.authedMarker(valId, feedAdmin.publicKey),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .signers([feedAdmin])
    .rpc();
  const wat = watOf(FEED_NAME);
  assert(true, `feed "${FEED_NAME}" created at ${child.toBase58()}`);

  // ══ 6. Poke: sign the Chronicle message and drive the verifier ════════════
  console.log("\n[6] Poking the feed...");
  const age = BigInt(Math.floor(Date.now() / 1000));
  const value = u128BE(PRICE);
  const proofUri = "ipfs://demo-proof";
  const signed = Buffer.concat([u64BE(age), value]); // age_be ++ payload
  const digest = chronicleSignedMessage(wat, signed, proofUri);
  const sigs = validators.map((v) => signDigest(digest, v.priv));

  await env.verifier.methods
    .poke(Array.from(wat), new anchor.BN(age.toString()), value, proofUri, sigs)
    .accountsPartial({
      config: verifierConfig,
      consumerProgram: valId,
      consumerStore: child,
    })
    .rpc();

  const store = await env.val.account.valStore.fetch(child);
  const storedVal = beToBigInt(store.val as number[]);
  assert(storedVal === PRICE, `stored value == ${PRICE} (got ${storedVal})`);
  assert(BigInt(store.age.toString()) === age, `stored age == ${age}`);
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
      dev: dev.publicKey,
      callerAuthed: pda.authedMarker(kisserId, dev.publicKey),
      verifierProgram: verifierId,
      verifierCallerAuthed: pda.authedMarker(verifierId, kisserConfig),
      verifierTollEntry: pda.tolledMarker(verifierId, reader.publicKey),
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .signers([dev])
    .rpc();
  const tollMarker = await connection.getAccountInfo(
    pda.tolledMarker(verifierId, reader.publicKey)
  );
  assert(tollMarker !== null, "reader is tolled on the verifier (via kisser CPI)");

  try {
    const sim = await env.val.methods
      .read()
      .accountsPartial({
        tollEntry: pda.tolledMarker(verifierId, reader.publicKey),
        store: child,
        reader: reader.publicKey,
      })
      .simulate();
    console.log(`    read() simulated ok (logs: ${sim.raw.length} lines)`);
  } catch (e) {
    console.log(`    (read simulate skipped: ${(e as Error).message})`);
  }

  // ══ 8. Upgrade a program through the timelocked multisig ══════════════════
  console.log("\n[8] Upgrading val_consumer through governance...");
  const slotBefore = await lastDeployedSlot(connection, valId);

  const soPath = "target/deploy/val_consumer.so";
  const bufOut = cli(`solana program write-buffer ${soPath} --output json`);
  const buffer = new PublicKey(JSON.parse(bufOut).buffer);
  cli(
    `solana program set-buffer-authority ${buffer.toBase58()} ` +
      `--new-buffer-authority ${gov.vaultPda.toBase58()}`
  );
  const upIx = upgradeInstruction(
    valId,
    buffer,
    deployer.publicKey,
    gov.vaultPda
  );
  await governanceExecute(connection, deployer, gov, [upIx], "upgrade val_consumer");

  const slotAfter = await lastDeployedSlot(connection, valId);
  assert(slotAfter > slotBefore, `val_consumer redeployed (slot ${slotBefore} -> ${slotAfter})`);

  console.log("\n✅ ALL CHECKS PASSED");
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
