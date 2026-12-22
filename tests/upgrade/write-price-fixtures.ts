/**
 * Writes price accounts into a directory, one file per account named by its address:
 *
 *   ts-node tests/upgrade/write-price-fixtures.ts <directory> [next]
 *
 * With no second argument it writes the accounts of `price-fixtures.ts`, stamped ten
 * minutes before now, for `make test-upgrade`. With `next` it writes the next layout's
 * three accounts, stamped a minute before now, for `make test-v4`. Either way the
 * make target loads every file it wrote with `--account`.
 */
import { mkdirSync, writeFileSync } from "fs";
import { join } from "path";
import {
  accountFile,
  nextLayoutFixtures,
  priceFixtures,
} from "./price-fixtures";

const UPGRADE_STAMPED_BEFORE_NOW_SECONDS = 600;
const NEXT_STAMPED_BEFORE_NOW_SECONDS = 60;

const [directory, which] = process.argv.slice(2);
if (!directory) throw new Error("Name the directory to write the accounts to");
if (which !== undefined && which !== "next") {
  throw new Error(`Unknown set of accounts: ${which}`);
}
mkdirSync(directory, { recursive: true });
const now = Math.floor(Date.now() / 1000);
const fixtures =
  which === "next"
    ? nextLayoutFixtures(now - NEXT_STAMPED_BEFORE_NOW_SECONDS)
    : priceFixtures(now - UPGRADE_STAMPED_BEFORE_NOW_SECONDS);
for (const fixture of Object.values(fixtures)) {
  writeFileSync(
    join(directory, `${fixture.address.toBase58()}.json`),
    JSON.stringify(accountFile(fixture)),
  );
}
