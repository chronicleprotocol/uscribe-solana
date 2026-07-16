import * as multisig from "@sqds/multisig";
import {
  Connection,
  Keypair,
  PublicKey,
  TransactionInstruction,
  TransactionMessage,
} from "@solana/web3.js";

const { Permissions } = multisig.types;

export interface Governance {
  multisigPda: PublicKey;
  vaultPda: PublicKey;
  members: Keypair[];
  threshold: number;
  timeLock: number; // seconds
}

export function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

/**
 * Creates a Squads v4 multisig with `threshold`-of-`members.length` approvals and
 * a `timeLock` (seconds) hold-up before an approved transaction may execute.
 * Returns the multisig + its default vault (index 0) — the vault is what becomes
 * the programs' upgrade authority and the verifier's sole `auth` member.
 *
 * NOTE: written against the `@sqds/multisig` v2 rpc API. If method signatures
 * differ in your installed version, this file is the only place to adjust.
 */
export async function createGovernance(
  connection: Connection,
  feePayer: Keypair,
  members: Keypair[],
  threshold: number,
  timeLock: number
): Promise<Governance> {
  const createKey = Keypair.generate();
  const [multisigPda] = multisig.getMultisigPda({
    createKey: createKey.publicKey,
  });
  const [vaultPda] = multisig.getVaultPda({ multisigPda, index: 0 });

  const [programConfigPda] = multisig.getProgramConfigPda({});
  const programConfig =
    await multisig.accounts.ProgramConfig.fromAccountAddress(
      connection,
      programConfigPda
    );

  const sig = await multisig.rpc.multisigCreateV2({
    connection,
    createKey,
    creator: feePayer,
    multisigPda,
    configAuthority: null,
    threshold,
    members: members.map((m) => ({
      key: m.publicKey,
      permissions: Permissions.all(),
    })),
    timeLock,
    treasury: programConfig.treasury,
    rentCollector: null,
    sendOptions: { skipPreflight: true },
  });
  await connection.confirmTransaction(sig, "confirmed");

  return { multisigPda, vaultPda, members, threshold, timeLock };
}

async function nextTransactionIndex(
  connection: Connection,
  multisigPda: PublicKey
): Promise<bigint> {
  const info = await multisig.accounts.Multisig.fromAccountAddress(
    connection,
    multisigPda
  );
  return BigInt(Number(info.transactionIndex) + 1);
}

/**
 * Runs `instructions` as a single governance action: create a vault transaction,
 * open a proposal, gather `threshold` approvals, wait out the timelock, then
 * execute. The inner instructions execute with the vault PDA as signer.
 */
export async function governanceExecute(
  connection: Connection,
  feePayer: Keypair,
  gov: Governance,
  instructions: TransactionInstruction[],
  label: string
): Promise<void> {
  const { multisigPda, vaultPda, members, threshold, timeLock } = gov;
  const transactionIndex = await nextTransactionIndex(connection, multisigPda);
  const proposer = members[0];

  const { blockhash } = await connection.getLatestBlockhash();
  const message = new TransactionMessage({
    payerKey: vaultPda,
    recentBlockhash: blockhash,
    instructions,
  });

  console.log(`  [gov] "${label}" — creating vault tx #${transactionIndex}`);
  await multisig.rpc.vaultTransactionCreate({
    connection,
    feePayer: proposer,
    multisigPda,
    transactionIndex,
    creator: proposer.publicKey,
    vaultIndex: 0,
    ephemeralSigners: 0,
    transactionMessage: message,
    memo: label,
    sendOptions: { skipPreflight: true },
  });

  await multisig.rpc.proposalCreate({
    connection,
    feePayer: proposer,
    multisigPda,
    transactionIndex,
    creator: proposer,
    sendOptions: { skipPreflight: true },
  });

  for (let i = 0; i < threshold; i++) {
    await multisig.rpc.proposalApprove({
      connection,
      feePayer: members[i],
      multisigPda,
      transactionIndex,
      member: members[i],
      sendOptions: { skipPreflight: true },
    });
  }
  console.log(`  [gov] approved by ${threshold} member(s); waiting timelock ${timeLock}s`);
  await sleep((timeLock + 2) * 1000);

  const sig = await multisig.rpc.vaultTransactionExecute({
    connection,
    feePayer: proposer,
    multisigPda,
    transactionIndex,
    member: proposer.publicKey,
    signers: [proposer],
    sendOptions: { skipPreflight: true },
  });
  await connection.confirmTransaction(sig, "confirmed");
  console.log(`  [gov] executed "${label}" (${sig})`);
}
