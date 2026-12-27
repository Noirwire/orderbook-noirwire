/**
 * The move to the next layout through the admin's steps, as `tests/v4-migration.test.ts`
 * runs it, on a ledger first grown to the live exchange's 8,192 seats: every perp
 * market's heap grows to two entries a seat of it, and every step's compute is measured
 * at that size.
 */
import "./orderbook/exchange-on-solana";
import "./orderbook/set-up";
import "./v4/ledger-8192";
import "./v4/migration";
