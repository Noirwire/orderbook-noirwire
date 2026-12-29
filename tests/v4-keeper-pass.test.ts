/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then one
 * keeper's account-wide liquidation pass measured over a full seat table: every seat of
 * the 2,048-seat ledger in use, the new ones at twelve positions (`tests/v4/keeper-pass.ts`).
 * Filling the table takes most of the run, so it runs only through `make test-keeper-pass`.
 */
import "./v4-story";
import "./v4/keeper-pass";
