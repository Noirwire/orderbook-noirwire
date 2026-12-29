/**
 * Refuses a mainnet build that could write a price, carries a test network's
 * instruction or does not declare the program id it was built for: `make
 * check-mainnet` runs it on the build's interface file and binary. The build
 * must have `sync_price`, `sync_quote` and `sync_price_v4`, in both, and none
 * of the test networks' instructions in either: the price writers
 * (`publish_price`, `reset_price`, `publish_price_v4`, `reset_price_v4`,
 * `dev_activate_v4`) and the ones that create a risk page, the sidecar, a pool
 * page's reserve, the custody meter or the inbox cursor outside the migration
 * (`dev_create_risk_page_v4`, `dev_sidecar_v4`, `dev_pool_reserve_v4`,
 * `dev_meter_v4`, `dev_cursor_v4`). An instruction that is in the binary but
 * left out of the interface file would still run. Every other instruction of the
 * test network build's interface file must be in both, so a real instruction
 * that a feature flag left out is refused too.
 */
import { createHash } from "crypto";
import { readFileSync } from "fs";

type Idl = { address: string; instructions: { name: string }[] };

const TEST_NETWORK_ONLY = [
  "publish_price",
  "reset_price",
  "publish_price_v4",
  "reset_price_v4",
  "dev_activate_v4",
  "dev_create_risk_page_v4",
  "dev_sidecar_v4",
  "dev_pool_reserve_v4",
  "dev_meter_v4",
  "dev_cursor_v4",
  "dev_claim_book_v4",
];
const PRICE_SYNCS = ["sync_price", "sync_quote", "sync_price_v4"];

const discriminator = (name: string): Buffer =>
  createHash("sha256").update(`global:${name}`).digest().subarray(0, 8);

/**
 * What is wrong with the build, empty when nothing is. `everyInstruction`, the names in
 * the test network build's interface file, are each required in the mainnet build's
 * interface file and binary, but for the test-only ones, which are refused.
 */
export function mainnetBuildFaults(
  idl: Idl,
  binary: Buffer,
  declaredId: string,
  everyInstruction: string[] = [],
): string[] {
  const names = idl.instructions.map((instruction) => instruction.name);
  const has = (name: string) => [
    names.includes(name),
    binary.includes(discriminator(name)),
  ];
  const required = [
    ...PRICE_SYNCS,
    ...everyInstruction.filter(
      (name) =>
        !TEST_NETWORK_ONLY.includes(name) && !PRICE_SYNCS.includes(name),
    ),
  ];
  return [
    ...TEST_NETWORK_ONLY.filter((name) => has(name).some(Boolean)).map(
      (name) => `has ${name}`,
    ),
    ...required
      .filter((name) => !has(name).every(Boolean))
      .map((name) => `lacks ${name}`),
    ...(idl.address === declaredId ? [] : [`declares ${idl.address}`]),
  ];
}

function main(): void {
  const [idlPath, binaryPath, declaredId, testIdlPath] = process.argv.slice(2);
  if (!idlPath || !binaryPath || !declaredId || !testIdlPath) {
    console.error(
      "Usage: mainnet-build.ts <interface file> <program binary> <declared id> <test network interface file>",
    );
    process.exit(2);
  }
  const idl = JSON.parse(readFileSync(idlPath, "utf8")) as Idl;
  const binary = readFileSync(binaryPath);
  const every = (
    JSON.parse(readFileSync(testIdlPath, "utf8")) as Idl
  ).instructions.map(({ name }) => name);
  const faults = mainnetBuildFaults(idl, binary, declaredId, every);
  if (faults.length > 0) {
    console.error(`The mainnet build ${faults.join(", ")}.`);
    process.exit(1);
  }
  console.log(
    `The mainnet build for ${declaredId} (${binary.length} bytes) has every one of the ${every.length - TEST_NETWORK_ONLY.length} instructions of the test network build but its ${TEST_NETWORK_ONLY.length} test-only ones, sync_price, sync_quote and sync_price_v4 among them, and no instruction that writes a price or exists only on a test network.`,
  );
}

if (require.main === module) main();
