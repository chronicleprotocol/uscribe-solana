/**
 * Stage (devnet) bootstrap — the deployable counterpart of the localnet e2e.
 *
 * Assumes the three programs are already deployed (anchor deploy) with the
 * deployer wallet as upgrade authority. Idempotent: every step checks on-chain
 * state first, so it can be re-run after a partial failure.
 *
 *   1. verifier.initialize(deployer, BAR)        (skipped if initialized)
 *   2. verifier.lift(VALIDATORS)                 (skips already-lifted slots)
 *   3. val.init_factory(deployer)                (skipped if initialized)
 *   4. kisser.initialize(deployer)               (skipped if initialized)
 *   5. rely: kisser on verifier; DEVS on factory + kisser
 *   6. Squads v4 multisig (members = deployer + DEVS, THRESHOLD, TIME_LOCK)
 *   7. rely vault on verifier
 *   8. transfer upgrade authority of all programs to the vault
 *   9. print (and optionally write) the chronicles config JSONs
 *
 * Env:
 *   RPC_URL           default https://api.devnet.solana.com
 *   DEPLOYER_KEYPAIR  keypair file (eg /dev/shm/deployer.json), default ~/.config/solana/id.json
 *   VALIDATORS        required: comma-separated 0x… 20-byte ECDSA addresses.
 *                     No two may share their first byte (slot = addr[0]).
 *   BAR               signature threshold, default 1
 *   DEVS              comma-separated base58 pubkeys of the other devs (deployer
 *                     is always included), default none
 *   THRESHOLD         multisig approvals required, default 1
 *   TIME_LOCK         multisig timelock seconds, default 0
 *   MULTISIG_ADDRESS  reuse an existing multisig instead of creating one
 *   SKIP_AUTHORITY_TRANSFER  set to keep upgrade authority with the deployer
 *   OUT_DIR           write the chronicles JSONs here (eg ../chronicles/solana/stage/solana-devnet)
 *
 * Run: RPC_URL=https://api.devnet.solana.com VALIDATORS=0x… npx ts-node scripts/init-stage.ts
 */
import { execSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as anchor from "@coral-xyz/anchor";
import { Keypair, PublicKey, LAMPORTS_PER_SOL } from "@solana/web3.js";
import * as squads from "@sqds/multisig";

import { makeEnv, programId, programDataAddress, RPC_URL, Env } from "./lib/env";
import * as pda from "./lib/pdas";

const ENV_NAME = "stage";
const CLUSTER_NAME = "solana-devnet";

const BAR = Number(process.env.BAR || "1");
const THRESHOLD = Number(process.env.THRESHOLD || "1");
const TIME_LOCK = Number(process.env.TIME_LOCK || "0");

function ok(msg: string) {
  console.log(`  ✓ ${msg}`);
}
function skip(msg: string) {
  console.log(`  - ${msg} (already done)`);
}

function parseValidators(): Buffer[] {
  const raw = process.env.VALIDATORS;
  if (!raw) {
    throw new Error(
      "VALIDATORS is required: comma-separated 0x… 20-byte ECDSA validator addresses"
    );
  }
  const out = raw.split(",").map((s) => {
    const h = s.trim().replace(/^0x/, "");
    const b = Buffer.from(h, "hex");
    if (b.length !== 20) throw new Error(`validator ${s} is not 20 bytes`);
    return b;
  });
  const slots = new Set(out.map((b) => b[0]));
  if (slots.size !== out.length) {
    throw new Error("two validators share their first byte (slot = addr[0])");
  }
  return out;
}

function parseDevs(deployer: PublicKey): PublicKey[] {
  const extra = (process.env.DEVS || "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((s) => new PublicKey(s));
  const all = [deployer, ...extra];
  return all.filter((k, i) => all.findIndex((o) => o.equals(k)) === i);
}

async function exists(env: Env, pk: PublicKey): Promise<boolean> {
  return (await env.connection.getAccountInfo(pk)) !== null;
}

/** rely `who` on a chronicle-std program (verifier / val / kisser), signed by the deployer. */
async function rely(
  env: Env,
  program: anchor.Program,
  pid: PublicKey,
  who: PublicKey,
  label: string
) {
  const marker = pda.authedMarker(pid, who);
  if (await exists(env, marker)) return skip(`rely ${label}`);
  await program.methods
    .rely(who)
    .accountsPartial({
      authority: env.deployer.publicKey,
      callerAuthed: pda.authedMarker(pid, env.deployer.publicKey),
      newMember: marker,
      payer: env.deployer.publicKey,
      systemProgram: anchor.web3.SystemProgram.programId,
    })
    .rpc();
  ok(`rely ${label}`);
}

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;
  const validators = parseValidators();
  const devs = parseDevs(deployer.publicKey);

  const verifierId = programId("verifier");
  const valId = programId("uscribe_val_consumer");
  const kisserId = programId("kisser");
  const verifierConfig = pda.verifierConfig(verifierId);
  const factory = pda.factory(valId);
  const kisserConfig = pda.kisserConfig(kisserId, verifierConfig);

  console.log(`RPC:      ${RPC_URL}`);
  console.log(`deployer: ${deployer.publicKey.toBase58()}`);
  console.log(`devs:     ${devs.map((d) => d.toBase58()).join(", ")}`);

  const balance = await connection.getBalance(deployer.publicKey);
  console.log(`balance:  ${(balance / LAMPORTS_PER_SOL).toFixed(3)} SOL`);
  if (balance < 1 * LAMPORTS_PER_SOL) {
    throw new Error(
      "deployer balance below 1 SOL; fund it first (solana airdrop / faucet.solana.com)"
    );
  }

  for (const [name, id] of [
    ["verifier", verifierId],
    ["uscribe_val_consumer", valId],
    ["kisser", kisserId],
  ] as const) {
    if (!(await exists(env, id))) {
      throw new Error(`program ${name} (${id.toBase58()}) not deployed — run anchor deploy first`);
    }
  }

  // ── 0. Squads multisig (members = devs) — first, so the vault can sit in
  // the default auth lists provided to the program inits below.
  console.log("\n[0] governance multisig");
  let multisigPda: PublicKey;
  let createKey: PublicKey;
  if (process.env.MULTISIG_ADDRESS) {
    multisigPda = new PublicKey(process.env.MULTISIG_ADDRESS);
    const ms = await squads.accounts.Multisig.fromAccountAddress(connection, multisigPda);
    createKey = ms.createKey;
    skip(`multisig ${multisigPda.toBase58()} (reused)`);
  } else {
    const createKeypair = Keypair.generate();
    createKey = createKeypair.publicKey;
    [multisigPda] = squads.getMultisigPda({ createKey });
    const [programConfigPda] = squads.getProgramConfigPda({});
    const programConfig = await squads.accounts.ProgramConfig.fromAccountAddress(
      connection,
      programConfigPda
    );
    const sig = await squads.rpc.multisigCreateV2({
      connection,
      createKey: createKeypair,
      creator: deployer,
      multisigPda,
      configAuthority: null,
      threshold: THRESHOLD,
      members: devs.map((key) => ({
        key,
        permissions: squads.types.Permissions.all(),
      })),
      timeLock: TIME_LOCK,
      treasury: programConfig.treasury,
      rentCollector: null,
      sendOptions: { skipPreflight: true },
    });
    await connection.confirmTransaction(sig, "confirmed");
    ok(`multisig created (${THRESHOLD}-of-${devs.length}, timelock ${TIME_LOCK}s)`);
  }
  const [vaultPda] = squads.getVaultPda({ multisigPda, index: 0 });
  console.log(`    multisig ${multisigPda.toBase58()}`);
  console.log(`    vault    ${vaultPda.toBase58()}`);

  // ── 1. verifier.initialize ────────────────────────────────────────────────
  console.log("\n[1] verifier");
  if (await exists(env, verifierConfig)) {
    skip("verifier.initialize");
  } else {
    await env.verifier.methods
      .initialize(deployer.publicKey, BAR)
      .accountsPartial({
        config: verifierConfig,
        firstAuthed: pda.authedMarker(verifierId, deployer.publicKey),
        payer: deployer.publicKey,
        program: verifierId,
        programData: programDataAddress(verifierId),
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok(`verifier.initialize (auth = deployer, bar = ${BAR})`);
  }

  // ── 2. lift validators (skip slots already holding the same address) ─────
  const info = await connection.getAccountInfo(verifierConfig);
  if (!info) throw new Error("verifier config vanished");
  const toLift: Buffer[] = [];
  for (const v of validators) {
    const slot = v[0];
    const current = info.data.subarray(8 + slot * 20, 8 + (slot + 1) * 20);
    if (current.equals(v)) continue;
    if (!current.every((b) => b === 0)) {
      throw new Error(
        `validator slot ${slot} already holds 0x${Buffer.from(current).toString("hex")}`
      );
    }
    toLift.push(v);
  }
  if (toLift.length === 0) {
    skip("verifier.lift");
  } else {
    await env.verifier.methods
      .lift(toLift.map((v) => Array.from(v)))
      .accountsPartial({
        config: verifierConfig,
        authority: deployer.publicKey,
        callerAuthed: pda.authedMarker(verifierId, deployer.publicKey),
      })
      .rpc();
    ok(`verifier.lift (${toLift.length} validator(s))`);
  }

  // ── 3. factory ────────────────────────────────────────────────────────────
  console.log("\n[2] factory");
  if (await exists(env, factory)) {
    skip("val.init_factory");
  } else {
    await env.val.methods
      .initFactory([...devs, vaultPda])
      .accountsPartial({
        factory,
        verifierProgram: verifierId,
        verifierConfig,
        payer: deployer.publicKey,
        program: valId,
        programData: programDataAddress(valId),
        verifierProgramData: programDataAddress(verifierId),
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .remainingAccounts(
        [...devs, vaultPda].map((d) => ({
          pubkey: pda.authedMarker(valId, d),
          isSigner: false,
          isWritable: true,
        }))
      )
      .rpc();
    ok(`val.init_factory (default auth list = ${devs.length} dev(s) + vault)`);
  }

  // ── 4. kisser ────────────────────────────────────────────────────────────
  console.log("\n[3] kisser");
  if (await exists(env, kisserConfig)) {
    skip("kisser.initialize");
  } else {
    await env.kisser.methods
      .initialize(deployer.publicKey)
      .accountsPartial({
        config: kisserConfig,
        firstAuthed: pda.authedMarker(kisserId, deployer.publicKey),
        verifierProgram: verifierId,
        verifierConfig,
        payer: deployer.publicKey,
        program: kisserId,
        programData: programDataAddress(kisserId),
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok("kisser.initialize (auth = deployer)");
  }

  // ── 5. rely: kisser on verifier, devs on factory + kisser ────────────────
  console.log("\n[4] auth wiring");
  await rely(env, env.verifier, verifierId, kisserConfig, "kisser on verifier");
  for (const dev of devs) {
    await rely(env, env.val, valId, dev, `dev ${dev.toBase58()} on factory`); // no-op when seeded at init
    await rely(env, env.kisser, kisserId, dev, `dev ${dev.toBase58()} on kisser`);
  }

  // ── 7. rely vault everywhere — governance must hold every auth set, not
  // just the verifier's, so it can manage feeds and kisser membership too.
  await rely(env, env.verifier, verifierId, vaultPda, "vault on verifier");
  await rely(env, env.val, valId, vaultPda, "vault on factory");
  await rely(env, env.kisser, kisserId, vaultPda, "vault on kisser");

  // ── 7b. router (stable read endpoint): auth = vault only, so retargets
  // always pass through governance.
  const routerId = programId("uscribe_val_router");
  const routerConfig = PublicKey.findProgramAddressSync(
    [Buffer.from("router")],
    routerId
  )[0];
  if (!(await exists(env, routerId))) {
    console.log("  ! uscribe_val_router program not deployed — skipping router init (deploy it and re-run)");
  } else if (await exists(env, routerConfig)) {
    skip("router.initialize");
  } else {
    await env.router.methods
      .initialize(vaultPda)
      .accountsPartial({
        config: routerConfig,
        firstAuthed: pda.authedMarker(routerId, vaultPda),
        payer: deployer.publicKey,
        program: routerId,
        programData: programDataAddress(routerId),
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok("router.initialize (auth = vault only)");
  }

  // ── 8. upgrade authority → vault ─────────────────────────────────────────
  console.log("\n[6] upgrade authority");
  if (process.env.SKIP_AUTHORITY_TRANSFER) {
    skip("authority transfer (SKIP_AUTHORITY_TRANSFER set)");
  } else {
    const keypairFile =
      process.env.DEPLOYER_KEYPAIR || path.join(os.homedir(), ".config", "solana", "id.json");
    const governed = [verifierId, valId, kisserId];
    if (await exists(env, routerId)) governed.push(routerId);
    for (const id of governed) {
      const authority = await currentUpgradeAuthority(env, id);
      if (authority && authority.equals(vaultPda)) {
        skip(`upgrade authority of ${id.toBase58()}`);
        continue;
      }
      execSync(
        `solana program set-upgrade-authority ${id.toBase58()} ` +
          `--new-upgrade-authority ${vaultPda.toBase58()} ` +
          `--skip-new-upgrade-authority-signer-check ` +
          `-u ${RPC_URL} -k ${keypairFile}`,
        { encoding: "utf8" }
      );
      ok(`upgrade authority of ${id.toBase58()} -> vault`);
    }
  }

  // ── 9. chronicles configs ────────────────────────────────────────────────
  console.log("\n[7] chronicles configs");
  const files: Record<string, object> = {
    "ChronicleVAO_Verifier.json": {
      name: "ChronicleVAO_Verifier",
      contract: "UScribeVerifier",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: verifierId.toBase58(),
      address: verifierConfig.toBase58(),
      IAuth: {
        authed: [
          deployer.publicKey.toBase58(),
          vaultPda.toBase58(),
          kisserConfig.toBase58(),
        ],
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IToll: { tolled: [], __chaincheck_disabled: false, __chaincheck_severity: "info" },
      IVerifier: {
        bar: BAR,
        validators: validators.map((v) => `0x${v.toString("hex")}`),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IUpgradeAuthority: {
        authority: vaultPda.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
    },
    "ChronicleVAO_ValConsumerFactory.json": {
      name: "ChronicleVAO_ValConsumerFactory",
      contract: "UScribe_ValConsumerFactory",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: valId.toBase58(),
      address: factory.toBase58(),
      IFactory: {
        verifierProgram: verifierId.toBase58(),
        verifierConfig: verifierConfig.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IAuth: {
        authed: [...devs.map((d) => d.toBase58()), vaultPda.toBase58()],
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IUpgradeAuthority: {
        authority: vaultPda.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
    },
    "ChronicleGovernance_Operations_Kiss.json": {
      name: "ChronicleGovernance_Operations_Kiss",
      contract: "Operations_Kiss",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: kisserId.toBase58(),
      address: kisserConfig.toBase58(),
      IKisser: {
        verifierProgram: verifierId.toBase58(),
        verifierConfig: verifierConfig.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IAuth: {
        authed: [...devs.map((d) => d.toBase58()), vaultPda.toBase58()],
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IUpgradeAuthority: {
        authority: vaultPda.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
    },
    "ChronicleVAO_ValConsumerRouter.json": {
      name: "ChronicleVAO_ValConsumerRouter",
      contract: "UScribe_ValConsumerRouter",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: routerId.toBase58(),
      address: routerConfig.toBase58(),
      IRouter: {
        consumerProgram: valId.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IAuth: {
        authed: [vaultPda.toBase58()],
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
      IUpgradeAuthority: {
        authority: vaultPda.toBase58(),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
    },
    "ChronicleGovernance_Multisig.json": {
      name: "ChronicleGovernance_Multisig",
      contract: "SquadsV4Multisig",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: "SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf",
      address: multisigPda.toBase58(),
      IMultisig: {
        createKey: createKey.toBase58(),
        vaultIndex: 0,
        vault: vaultPda.toBase58(),
        threshold: THRESHOLD,
        timeLock: TIME_LOCK,
        members: devs.map((d) => d.toBase58()),
        __chaincheck_disabled: false,
        __chaincheck_severity: "critical",
      },
    },
  };

  const outDir = process.env.OUT_DIR;
  for (const [file, json] of Object.entries(files)) {
    if (outDir) {
      fs.mkdirSync(outDir, { recursive: true });
      fs.writeFileSync(path.join(outDir, file), JSON.stringify(json, null, 2) + "\n");
      ok(`wrote ${path.join(outDir, file)}`);
    } else {
      console.log(`\n--- ${file} ---`);
      console.log(JSON.stringify(json, null, 2));
    }
  }

  console.log(`
NEXT:
  - ensure every dev above is in chronicles solana/wallets.json with scope
    "dev" and envs including "${ENV_NAME}" (the @devs references resolve
    through it; the on-chain sets must match exactly)
  - create feeds:  chro-sol uscribe create ${ENV_NAME} ${CLUSTER_NAME} ETH/USD --keypair prompt://
    and save the printed consumer JSON next to the files above
  - verify:        chro-sol cc ${ENV_NAME} -v && chro-sol uscribe hc factory ${ENV_NAME}
  - note: the vault (${vaultPda.toBase58()}) needs SOL before it can pay rent
    in governance-executed transactions`);
}

async function currentUpgradeAuthority(env: Env, program: PublicKey): Promise<PublicKey | null> {
  const info = await env.connection.getAccountInfo(programDataAddress(program));
  if (!info || info.data.length < 45 || info.data[12] !== 1) return null;
  return new PublicKey(info.data.subarray(13, 45));
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
