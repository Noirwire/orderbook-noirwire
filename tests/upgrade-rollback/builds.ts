/**
 * The two builds the story moves the program between: the build mainnet runs,
 * which the network starts with at the program's address (`UPGRADE_FROM_SO`),
 * and this one (`UPGRADE_SO`). The story tells which one runs by the program's
 * bytes on Solana and by what the rollup answers a stranger's abort of the
 * move, an instruction only this build has.
 */
import { readFileSync } from "fs";
import { MigrationInstructionsV4 } from "../../sdk/dist/index.js";
import { programDataOf } from "../../sdk/dist/operator/index.js";
import {
  PROGRAM_ID,
  addresses,
  refusal,
  rollup,
  send,
  solana,
  until,
} from "../support";
import { stranger } from "../orderbook/world";
import { EARLIER_BUILD_FILE, deployed } from "../upgrade/deploy";
import { NO_SUCH_INSTRUCTION } from "../upgrade/earlier-build";

export type Build = "previous" | "new";

const RUNS_THE_PROGRAM_WITHIN_MS = 180_000;
const moves = new MigrationInstructionsV4(PROGRAM_ID);

/** What each build answers a stranger's abort: this one refuses the signer, the previous one has no such instruction. */
const ANSWER: Record<Build, string> = {
  new: "NotAdmin",
  previous: NO_SUCH_INSTRUCTION,
};

/** Where the program file of `build` is, as the Makefile target names it. */
function buildPath(build: Build): string {
  const name = build === "new" ? "UPGRADE_SO" : "UPGRADE_FROM_SO";
  const path = process.env[name];
  if (path === undefined || path === "") {
    throw new Error(`Set ${name} to the ${build} build's program file`);
  }
  return path;
}

/** The program file of `build`. */
export const buildFile = (build: Build): Buffer =>
  readFileSync(buildPath(build));

/** The program's bytes past the loader's header, as Solana holds them now. */
export async function deployedBytes(): Promise<Uint8Array> {
  const account = await solana.getAccountInfo(addresses.programData);
  if (account === null) throw new Error("the program has no program data");
  return programDataOf(account.data).bytes;
}

/** Whether `deployed` is `file` followed by nothing but zeros, which is what a deploy into a longer account leaves. */
export const holdsFile = (deployed: Uint8Array, file: Buffer): boolean =>
  deployed.length >= file.length &&
  Buffer.from(deployed.subarray(0, file.length)).equals(file) &&
  deployed.subarray(file.length).every((byte) => byte === 0);

/** Whether the program on Solana is `build`, byte for byte, with only zeros after it. */
export const programHolds = async (build: Build): Promise<boolean> =>
  holdsFile(await deployedBytes(), buildFile(build));

/** What the rollup answers a stranger's `abort_migration_v4` now. */
export const strangersAbort = (): Promise<string> =>
  refusal(send(rollup, moves.abort(stranger.publicKey), stranger));

/** Waits until the rollup answers as `build` does. */
export async function rollupRuns(build: Build): Promise<void> {
  await until(
    async () => (await strangersAbort()).includes(ANSWER[build]),
    `the rollup to run the ${build} build`,
    RUNS_THE_PROGRAM_WITHIN_MS,
    2_000,
  );
}

/**
 * Deploys `build` over the program with the upgrade authority and waits until
 * the rollup runs it. The previous build goes back from the file saved before
 * the first upgrade (`EARLIER_BUILD_FILE`), as the runbook's way back does.
 */
export async function deployedAndRunning(build: Build): Promise<void> {
  await deployed(build === "new" ? buildPath("new") : EARLIER_BUILD_FILE);
  await rollupRuns(build);
}
