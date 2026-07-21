/**
 * Governance program upgrade: writes the program's new binary to a buffer,
 * hands the buffer to the Squads vault, then executes the BPF loader
 * `Upgrade` through governance (proposal → approvals → timelock → execute).
 * This is the only way to ship program changes once the vault holds the
 * upgrade authority.
 *
 * Env:
 *   RPC_URL           default https://api.devnet.solana.com
 *   DEPLOYER_KEYPAIR  a multisig member's keypair file (1-of-1: the deployer)
 *   MULTISIG_ADDRESS  required: the Squads multisig account
 *   PROGRAM           required: verifier | uscribe_val_consumer | kisser | uscribe_val_router
 *
 * Run: MULTISIG_ADDRESS=… PROGRAM=uscribe_val_consumer npm run gov-upgrade
 */
import { execSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { LAMPORTS_PER_SOL, PublicKey, SystemProgram, Transaction, sendAndConfirmTransaction } from "@solana/web3.js";

import { makeEnv, programId, RPC_URL } from "./lib/env";
import { lastDeployedSlot, upgradeInstruction } from "./lib/loader";
import { governanceExecute, loadGovernance } from "./lib/squads";

const PROGRAMS = ["verifier", "uscribe_val_consumer", "kisser", "uscribe_val_router"] as const;

async function main() {
  const env = makeEnv();
  const { connection, deployer } = env;

  const program = process.env.PROGRAM;
  if (!program || !PROGRAMS.includes(program as (typeof PROGRAMS)[number])) {
    throw new Error(`PROGRAM must be one of: ${PROGRAMS.join(", ")}`);
  }
  const multisigPda = new PublicKey(process.env.MULTISIG_ADDRESS ?? "");
  const soPath = `target/deploy/${program}.so`;
  if (!fs.existsSync(soPath)) {
    throw new Error(`${soPath} not found — run ./build.sh first`);
  }

  const gov = await loadGovernance(connection, multisigPda, [deployer]);
  const pid = programId(program);
  const keypairFile =
    process.env.DEPLOYER_KEYPAIR || path.join(os.homedir(), ".config", "solana", "id.json");

  console.log(`RPC:      ${RPC_URL}`);
  console.log(`program:  ${program} (${pid.toBase58()})`);
  console.log(`binary:   ${soPath} (${fs.statSync(soPath).size} bytes)`);
  console.log(`vault:    ${gov.vaultPda.toBase58()} (threshold ${gov.threshold}, timelock ${gov.timeLock}s)`);

  const slotBefore = await lastDeployedSlot(connection, pid);

  // The loader cannot grow ProgramData during an upgrade; extend it first
  // when the new binary is larger than the current allocation. ExtendProgram
  // needs no authority, only a rent payer.
  const { programDataAddress } = await import("./lib/env");
  const pdInfo = await connection.getAccountInfo(programDataAddress(pid));
  if (!pdInfo) throw new Error("program data account not found — is the program deployed?");
  const needed = 45 + fs.statSync(soPath).size; // metadata + binary
  if (pdInfo.data.length < needed) {
    // The CLI enforces a 10 KiB minimum per extend; anything above is
    // harmless headroom for future upgrades.
    const delta = Math.max(needed - pdInfo.data.length + 1024, 10240);
    console.log(`  extending program data by ${delta} bytes...`);
    execSync(
      `solana program extend ${pid.toBase58()} ${delta} -u ${RPC_URL} -k ${keypairFile}`,
      { encoding: "utf8" }
    );
  }

  // The vault pays nothing here (spill covers rent deltas), but keep a little
  // SOL on it so future governance actions can pay rent.
  const vaultBalance = await connection.getBalance(gov.vaultPda);
  if (vaultBalance < 0.01 * LAMPORTS_PER_SOL) {
    console.log("  funding vault with 0.05 SOL...");
    const tx = new Transaction().add(
      SystemProgram.transfer({
        fromPubkey: deployer.publicKey,
        toPubkey: gov.vaultPda,
        lamports: 0.05 * LAMPORTS_PER_SOL,
      })
    );
    await sendAndConfirmTransaction(connection, tx, [deployer]);
  }

  // 1. Write the new binary to a buffer (deployer pays), then hand the buffer
  // to the vault so only governance can consume it.
  console.log("  writing buffer (this can take a while)...");
  const bufOut = execSync(
    `solana program write-buffer ${soPath} -u ${RPC_URL} -k ${keypairFile} --output json`,
    { encoding: "utf8" }
  );
  const buffer = new PublicKey(JSON.parse(bufOut).buffer);
  console.log(`  buffer: ${buffer.toBase58()}`);
  execSync(
    `solana program set-buffer-authority ${buffer.toBase58()} ` +
      `--new-buffer-authority ${gov.vaultPda.toBase58()} -u ${RPC_URL} -k ${keypairFile}`,
    { encoding: "utf8" }
  );

  // 2. Execute the loader Upgrade through governance; excess buffer lamports
  // spill back to the deployer.
  const ix = upgradeInstruction(pid, buffer, deployer.publicKey, gov.vaultPda);
  await governanceExecute(connection, deployer, gov, [ix], `upgrade ${program}`);

  const slotAfter = await lastDeployedSlot(connection, pid);
  if (slotAfter <= slotBefore) {
    throw new Error(`upgrade did not land (slot ${slotBefore} -> ${slotAfter})`);
  }
  console.log(`✓ ${program} upgraded (slot ${slotBefore} -> ${slotAfter})`);
}

main().catch((e) => {
  console.error("\n❌ FAILED:", e);
  process.exit(1);
});
