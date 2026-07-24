/**
 * Localnet bootstrap — deploy the three programs first (see scripts/localnet.sh
 * steps 0-4, or run this via that harness), then this script wires the full
 * governance model and writes the chronicles configs for local/solana-local.
 *
 * Two Squads v4 multisigs (the deployer is the sole member of each, 1-of-1,
 * timelock 0 — fine for local):
 *   - GOV  holds every sensitive role + all program upgrade authorities.
 *   - DEV  holds the creation roles (val factory owner, router owner).
 *
 * Steps:
 *   1. create GOV + DEV multisigs
 *   2. verifier.initialize(owner = deployer, BAR); lift(VALIDATORS)
 *   3. val.init_factory(owner = deployer, offboarder = GOV vault)
 *   4. router.init_factory(owner = deployer, retargeter = GOV vault)
 *   5. val.create("ETH/USD") + router.create(wat) → feed + route (as deployer)
 *   6. hand creation ownership to DEV: val.set_owner / router.set_owner(DEV vault)
 *   7. verifier.set_owner(GOV vault)
 *   8. transfer upgrade authority of all programs → GOV vault
 *   9. write chronicles configs to OUT_DIR
 *
 * Env: RPC_URL (default http://127.0.0.1:8899), DEPLOYER_KEYPAIR,
 *      OUT_DIR (default ../chronicles/solana/local/solana-local).
 */
import { execSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as anchor from "@coral-xyz/anchor";
import { Keypair, PublicKey, LAMPORTS_PER_SOL } from "@solana/web3.js";
import * as squads from "@sqds/multisig";

import { makeEnv, programId, programDataAddress, REPO_ROOT, RPC_URL, Env } from "./lib/env";
import * as pda from "./lib/pdas";
import { watOf } from "./lib/chronicle";

const ENV_NAME = "local";
const CLUSTER_NAME = "solana-local";
const SQUADS_PROGRAM = "SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf";

const BAR = 1;
const FEED_NAME = "ETH/USD";
const PRICE = 3000n; // whole units; stored as an 18-decimal uint128

/// The validator set to lift (slot = addr[0] must be unique). Defaults to two
/// placeholder addresses (no private keys — fine for cc/read tests, but they
/// can't sign, so pokes would be rejected). To exercise `poa poke` end to end,
/// point VALIDATORS_FILE at the mock-API keyset so the on-chain verifier trusts
/// the same validators the mock API (scripts/mock_validators.py) signs with:
///   VALIDATORS_FILE=scripts/mock_validators.json ./scripts/localnet-init.sh
function parseValidators(): Buffer[] {
  const DEFAULT = [
    "1a642f0e3c3af545e7acbd38b07251b3990914f1",
    "5050a4f4b3f9338c3472dcc01a87c76a144b3c9c",
  ];
  let hexes: string[];
  if (process.env.VALIDATORS) {
    hexes = process.env.VALIDATORS.split(",").map((s) => s.trim()).filter(Boolean);
  } else if (process.env.VALIDATORS_FILE) {
    const f = process.env.VALIDATORS_FILE;
    const file = path.isAbsolute(f) ? f : path.resolve(REPO_ROOT, f);
    const data = JSON.parse(fs.readFileSync(file, "utf8"));
    hexes = (data.validators as Array<{ address: string }>).map((v) => v.address);
    console.log(`validators from ${file} (${hexes.length})`);
  } else {
    hexes = DEFAULT;
  }
  const out = hexes.map((s) => {
    const b = Buffer.from(s.replace(/^0x/, ""), "hex");
    if (b.length !== 20) throw new Error(`validator ${s} is not 20 bytes`);
    return b;
  });
  if (new Set(out.map((b) => b[0])).size !== out.length) {
    throw new Error("two validators share their first byte (slot = addr[0])");
  }
  return out;
}
const VALIDATORS = parseValidators();

function ok(msg: string) {
  console.log(`  ✓ ${msg}`);
}
function skip(msg: string) {
  console.log(`  - ${msg} (already done)`);
}
async function exists(env: Env, pk: PublicKey): Promise<boolean> {
  return (await env.connection.getAccountInfo(pk)) !== null;
}

async function createMultisig(env: Env, label: string): Promise<{ multisigPda: PublicKey; createKey: PublicKey; vault: PublicKey }> {
  const { connection, deployer } = env;
  const createKeypair = Keypair.generate();
  const createKey = createKeypair.publicKey;
  const [multisigPda] = squads.getMultisigPda({ createKey });
  const [programConfigPda] = squads.getProgramConfigPda({});
  const programConfig = await squads.accounts.ProgramConfig.fromAccountAddress(connection, programConfigPda);
  const sig = await squads.rpc.multisigCreateV2({
    connection,
    createKey: createKeypair,
    creator: deployer,
    multisigPda,
    configAuthority: null,
    threshold: 1,
    members: [{ key: deployer.publicKey, permissions: squads.types.Permissions.all() }],
    timeLock: 0,
    treasury: programConfig.treasury,
    rentCollector: null,
    sendOptions: { skipPreflight: true },
  });
  await connection.confirmTransaction(sig, "confirmed");
  const [vault] = squads.getVaultPda({ multisigPda, index: 0 });
  ok(`${label} multisig ${multisigPda.toBase58()} (vault ${vault.toBase58()})`);
  return { multisigPda, createKey, vault };
}

async function currentUpgradeAuthority(env: Env, id: PublicKey): Promise<PublicKey | null> {
  const info = await env.connection.getAccountInfo(programDataAddress(id));
  if (!info) return null;
  // ProgramData: u32 tag(3) + u64 slot + Option<Pubkey>(1 + 32).
  if (info.data[12] === 0) return null;
  return new PublicKey(info.data.subarray(13, 45));
}

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const verifierId = programId("verifier");
  const valId = programId("uscribe_val_consumer");
  const routerId = programId("uscribe_val_router");
  const verifierConfig = pda.verifierConfig(verifierId);
  const factory = pda.factory(valId);
  const routerFactory = pda.routerFactory(routerId);

  console.log(`RPC:      ${RPC_URL}`);
  console.log(`deployer: ${deployer.publicKey.toBase58()}`);
  for (const [name, id] of [["verifier", verifierId], ["uscribe_val_consumer", valId], ["uscribe_val_router", routerId]] as const) {
    if (!(await exists(env, id))) throw new Error(`program ${name} (${id.toBase58()}) not deployed — deploy first`);
  }

  // ── 1. governance + dev multisigs ─────────────────────────────────────────
  console.log("\n[1] multisigs");
  const gov = await createMultisig(env, "GOV");
  const dev = await createMultisig(env, "DEV");

  // ── 2. verifier ────────────────────────────────────────────────────────────
  console.log("\n[2] verifier");
  if (await exists(env, verifierConfig)) {
    skip("verifier.initialize");
  } else {
    await env.verifier.methods
      .initialize(deployer.publicKey, BAR)
      .accountsPartial({
        config: verifierConfig,
        payer: deployer.publicKey,
        program: verifierId,
        programData: programDataAddress(verifierId),
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok(`verifier.initialize (owner = deployer, bar = ${BAR})`);
  }
  await env.verifier.methods
    .lift(VALIDATORS.map((v) => Array.from(v)))
    .accountsPartial({ config: verifierConfig, authority: deployer.publicKey })
    .rpc();
  ok(`verifier.lift (${VALIDATORS.length} validators)`);

  // ── 3-4. factories (owner = deployer for now; roles handed over below) ─────
  console.log("\n[3] factories");
  if (await exists(env, factory)) {
    skip("val.init_factory");
  } else {
    await env.val.methods
      .initFactory(deployer.publicKey, gov.vault)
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
      .rpc();
    ok("val.init_factory (owner = deployer, offboarder = GOV vault)");
  }
  if (await exists(env, routerFactory)) {
    skip("router.init_factory");
  } else {
    await env.router.methods
      .initFactory(deployer.publicKey, gov.vault)
      .accountsPartial({
        factory: routerFactory,
        payer: deployer.publicKey,
        program: routerId,
        programData: programDataAddress(routerId),
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok("router.init_factory (owner = deployer, retargeter = GOV vault)");
  }

  // ── 5. create the ETH/USD feed + route (as the deployer, still the owner) ──
  console.log("\n[4] feed + route");
  const wat = watOf(FEED_NAME);
  const feedIndex = 0n; // fresh local deploy → first child
  const child = pda.valChild(valId, wat, feedIndex);
  if (await exists(env, child)) {
    skip(`val.create ${FEED_NAME}`);
  } else {
    await env.val.methods
      .create(FEED_NAME, Array.from(wat))
      .accountsPartial({
        factory,
        child,
        authority: deployer.publicKey,
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok(`val.create ${FEED_NAME} → ${child.toBase58()}`);
  }
  const routeIndex = 0n;
  const routePda = pda.route(routerId, wat, routeIndex);
  if (await exists(env, routePda)) {
    skip("router.create route");
  } else {
    await env.router.methods
      .create(Array.from(wat))
      .accountsPartial({
        factory: routerFactory,
        route: routePda,
        targetProgram: valId,
        targetStore: child,
        authority: deployer.publicKey,
        systemProgram: anchor.web3.SystemProgram.programId,
      })
      .rpc();
    ok(`router.create → ${routePda.toBase58()}`);
  }

  // ── 6-7. hand ownership to the vaults ──────────────────────────────────────
  console.log("\n[5] ownership handover");
  await env.val.methods.setOwner(dev.vault).accountsPartial({ factory, authority: deployer.publicKey }).rpc();
  ok("val.set_owner(DEV vault)");
  await env.router.methods.setOwner(dev.vault).accountsPartial({ factory: routerFactory, authority: deployer.publicKey }).rpc();
  ok("router.set_owner(DEV vault)");
  await env.verifier.methods.setOwner(gov.vault).accountsPartial({ config: verifierConfig, authority: deployer.publicKey }).rpc();
  ok("verifier.set_owner(GOV vault)");

  // ── 8. upgrade authority → GOV vault ───────────────────────────────────────
  console.log("\n[6] upgrade authority");
  const keypairFile = process.env.DEPLOYER_KEYPAIR || path.join(os.homedir(), ".config", "solana", "id.json");
  for (const id of [verifierId, valId, routerId]) {
    const authority = await currentUpgradeAuthority(env, id);
    if (authority && authority.equals(gov.vault)) {
      skip(`upgrade authority of ${id.toBase58()}`);
      continue;
    }
    execSync(
      `solana program set-upgrade-authority ${id.toBase58()} --new-upgrade-authority ${gov.vault.toBase58()} ` +
        `--skip-new-upgrade-authority-signer-check -u ${RPC_URL} -k ${keypairFile}`,
      { encoding: "utf8" }
    );
    ok(`upgrade authority of ${id.toBase58()} -> GOV vault`);
  }

  // ── 9. chronicles configs ──────────────────────────────────────────────────
  console.log("\n[7] chronicles configs");
  const cc = { __chaincheck_disabled: false, __chaincheck_severity: "critical" };
  const multisigFile = (name: string, m: { multisigPda: PublicKey; createKey: PublicKey; vault: PublicKey }) => ({
    name,
    contract: "SquadsV4Multisig",
    cluster: CLUSTER_NAME,
    environment: ENV_NAME,
    programId: SQUADS_PROGRAM,
    address: m.multisigPda.toBase58(),
    IMultisig: { createKey: m.createKey.toBase58(), vaultIndex: 0, vault: m.vault.toBase58(), threshold: 1, timeLock: 0, members: [deployer.publicKey.toBase58()], ...cc },
  });

  const files: Record<string, object> = {
    "ChronicleVAO_Verifier.json": {
      name: "ChronicleVAO_Verifier",
      contract: "UScribeVerifier",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: verifierId.toBase58(),
      address: verifierConfig.toBase58(),
      IOwnable: { owner: gov.vault.toBase58(), ...cc },
      IVerifier: { bar: BAR, validators: VALIDATORS.map((v) => `0x${v.toString("hex")}`), ...cc },
      IUpgradeAuthority: { authority: gov.vault.toBase58(), ...cc },
    },
    "ChronicleVAO_ValConsumerFactory.json": {
      name: "ChronicleVAO_ValConsumerFactory",
      contract: "UScribe_ValConsumerFactory",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: valId.toBase58(),
      address: factory.toBase58(),
      IFactory: { verifierProgram: verifierId.toBase58(), verifierConfig: verifierConfig.toBase58(), ...cc },
      IOwnable: { owner: dev.vault.toBase58(), offboarder: gov.vault.toBase58(), ...cc },
      IUpgradeAuthority: { authority: gov.vault.toBase58(), ...cc },
    },
    "ChronicleVAO_ValRouterFactory.json": {
      name: "ChronicleVAO_ValRouterFactory",
      contract: "UScribe_ValRouterFactory",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: routerId.toBase58(),
      address: routerFactory.toBase58(),
      IRouter: { ...cc },
      IOwnable: { owner: dev.vault.toBase58(), retargeter: gov.vault.toBase58(), ...cc },
      IUpgradeAuthority: { authority: gov.vault.toBase58(), ...cc },
    },
    "ChronicleVAO_ETH_USD_Consumer_0.json": {
      name: "ChronicleVAO_ETH_USD_Consumer_0",
      contract: "UScribe_ValConsumer",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: valId.toBase58(),
      address: child.toBase58(),
      factory: factory.toBase58(),
      index: 0,
      IUScribe: {
        wat: `0x${Buffer.from(wat).toString("hex")}`,
        name: FEED_NAME,
        decimals: 18,
        verifierProgram: verifierId.toBase58(),
        verifierConfig: verifierConfig.toBase58(),
        ...cc,
      },
      VAO: { stalenessThreshold: 86400, stalenessOffset: 600, stalenessMonitoringDisabled: false },
    },
    "ChronicleVAO_ETH_USD_Router_0.json": {
      name: "ChronicleVAO_ETH_USD_Router_0",
      contract: "UScribe_ValRouter",
      cluster: CLUSTER_NAME,
      environment: ENV_NAME,
      programId: routerId.toBase58(),
      address: routePda.toBase58(),
      factory: routerFactory.toBase58(),
      index: 0,
      IRoute: {
        wat: `0x${Buffer.from(wat).toString("hex")}`,
        name: FEED_NAME,
        targetProgram: valId.toBase58(),
        targetStore: child.toBase58(),
        ...cc,
      },
    },
    "ChronicleGovernance_Multisig.json": multisigFile("ChronicleGovernance_Multisig", gov),
    "ChronicleGovernance_DevMultisig.json": multisigFile("ChronicleGovernance_DevMultisig", dev),
  };

  const outDir = process.env.OUT_DIR || path.resolve(__dirname, "..", "..", "chronicles", "solana", "local", "solana-local");
  fs.mkdirSync(outDir, { recursive: true });
  for (const [file, json] of Object.entries(files)) {
    fs.writeFileSync(path.join(outDir, file), JSON.stringify(json, null, 2) + "\n");
    ok(`wrote ${path.join(outDir, file)}`);
  }

  // The validator set is a standalone per-env file (like chronicles'
  // deployments/<env>/feeds.json), one directory above the cluster configs.
  const validatorsJson = {
    validators: VALIDATORS.map((v, i) => ({
      state: "onboarded",
      address: `0x${v.toString("hex")}`,
      name: `local-${i + 1}`,
    })),
  };
  const validatorsPath = path.resolve(outDir, "..", "validators.json");
  fs.writeFileSync(validatorsPath, JSON.stringify(validatorsJson, null, 2) + "\n");
  ok(`wrote ${validatorsPath}`);

  // Remove any stale files from earlier models (kisser; the old router
  // factory / route file names before the ValRouterFactory + _Router_ rename).
  for (const stale of [
    "ChronicleGovernance_Operations_Kiss.json",
    "ChronicleVAO_ValConsumerRouter.json",
    "ChronicleVAO_ETH_USD_Route_0.json",
  ]) {
    const p = path.join(outDir, stale);
    if (fs.existsSync(p)) {
      fs.rmSync(p);
      ok(`removed stale ${stale}`);
    }
  }

  console.log(`\nPRICE reference (not poked): ${PRICE} ${FEED_NAME}`);
  console.log("done.");
}

main().then(
  () => process.exit(0),
  (e) => {
    console.error(e);
    process.exit(1);
  }
);
