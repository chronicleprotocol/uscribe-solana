import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as anchor from "@coral-xyz/anchor";
import { Connection, Keypair, PublicKey } from "@solana/web3.js";

export const REPO_ROOT = path.resolve(__dirname, "..", "..");
export const RPC_URL = process.env.RPC_URL || "http://127.0.0.1:8899";

/** The BPF upgradeable loader — owner of every deployed program's ProgramData. */
export const BPF_LOADER_UPGRADEABLE = new PublicKey(
  "BPFLoaderUpgradeab1e11111111111111111111111"
);

export function loadKeypair(file: string): Keypair {
  const raw = JSON.parse(fs.readFileSync(file, "utf8"));
  return Keypair.fromSecretKey(Uint8Array.from(raw));
}

/** The CLI/deployer wallet (`~/.config/solana/id.json`) — payer + initial deployer. */
export function deployerKeypair(): Keypair {
  const file =
    process.env.DEPLOYER_KEYPAIR ||
    path.join(os.homedir(), ".config", "solana", "id.json");
  return loadKeypair(file);
}

/** Reads a program's on-chain id from its deploy keypair in target/deploy. */
export function programId(name: string): PublicKey {
  return loadKeypair(
    path.join(REPO_ROOT, "target", "deploy", `${name}-keypair.json`)
  ).publicKey;
}

/** Loads an Anchor `Program` from the generated IDL (address is embedded). */
export function loadProgram(
  idlName: string,
  provider: anchor.AnchorProvider
): anchor.Program {
  const idlPath = path.join(REPO_ROOT, "target", "idl", `${idlName}.json`);
  if (!fs.existsSync(idlPath)) {
    throw new Error(
      `Missing IDL ${idlPath}. Run \`anchor build\` first (the orchestrator does this).`
    );
  }
  const idl = JSON.parse(fs.readFileSync(idlPath, "utf8"));
  return new anchor.Program(idl, provider);
}

export interface Env {
  connection: Connection;
  provider: anchor.AnchorProvider;
  deployer: Keypair;
  verifier: anchor.Program;
  val: anchor.Program;
  kisser: anchor.Program;
  router: anchor.Program;
}

export function makeEnv(): Env {
  const connection = new Connection(RPC_URL, "confirmed");
  const deployer = deployerKeypair();
  const provider = new anchor.AnchorProvider(
    connection,
    new anchor.Wallet(deployer),
    { commitment: "confirmed" }
  );
  anchor.setProvider(provider);
  return {
    connection,
    provider,
    deployer,
    verifier: loadProgram("verifier", provider),
    val: loadProgram("uscribe_val_consumer", provider),
    kisser: loadProgram("kisser", provider),
    router: loadProgram("uscribe_val_router", provider),
  };
}

/** Derives a program's ProgramData address (holds its upgrade authority). */
export function programDataAddress(program: PublicKey): PublicKey {
  return PublicKey.findProgramAddressSync(
    [program.toBuffer()],
    BPF_LOADER_UPGRADEABLE
  )[0];
}
