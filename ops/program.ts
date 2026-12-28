/**
 * The program deployed at a deployment's id, refused unless it is the mainnet
 * build on this machine. Reading the program data account and comparing its
 * bytes are the client's operator functions; this reads the build's file.
 */
import { existsSync, readFileSync } from "fs";
import { UPGRADEABLE_LOADER_ID } from "../sdk/dist/index.js";
import {
  deployedDiffers,
  programDataOf,
  type Deployed,
} from "../sdk/dist/operator/index.js";
import { rollupIsRunBy, type Target } from "./deployment";

/** The program at the deployment's id as Solana keeps it, whatever its bytes are. */
export async function deployedProgram(on: Target): Promise<Deployed> {
  const account = await on.solana.getAccountInfo(
    on.instructions.addresses.programData,
  );
  if (!account?.owner.equals(UPGRADEABLE_LOADER_ID)) {
    throw new Error(
      `No upgradeable program is deployed at ${on.instructions.programId.toBase58()}. Nothing was sent.`,
    );
  }
  return programDataOf(account.data);
}

/**
 * The program at the deployment's id, refused unless it is the local mainnet
 * build at `BUILT_PROGRAM` byte for byte. That build declares this id, and
 * `make check-mainnet DECLARED_ID=<id>` makes it. With `running`, the file
 * the program is compared with is that one instead: the build mainnet runs
 * before an upgrade.
 */
export async function deployedAsBuilt(
  on: Target,
  running?: string,
): Promise<Deployed> {
  const id = on.instructions.programId.toBase58();
  const path = running ?? on.builtProgramPath;
  if (!path || !existsSync(path)) {
    throw new Error(
      running
        ? `RUNNING_BUILD ${path} does not exist. Nothing was sent.`
        : `${path ?? "BUILT_PROGRAM"} is missing: build it with make check-mainnet DECLARED_ID=${id}. Nothing was sent.`,
    );
  }
  const deployed = await deployedProgram(on);
  const differs = deployedDiffers(deployed.bytes, readFileSync(path));
  if (differs) throw new Error(`${differs}. Nothing was sent.`);
  return deployed;
}

/**
 * What a long-running bot checks before its first round: on mainnet, that the
 * program deployed is the build here, and everywhere, that the rollup is the
 * deployment's.
 */
export async function botStarts(on: Target): Promise<void> {
  if (on.profile === "mainnet") await deployedAsBuilt(on);
  await rollupIsRunBy(on);
}
