/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then one
 * keeper's account-wide liquidation pass measured over a full seat table: every seat of
 * the 2,048-seat ledger in use, the new ones at twelve positions (`tests/v4/keeper-pass.ts`).
 * Filling the table takes most of the run, so it runs only through `make test-keeper-pass`.
 */
import "./orderbook/exchange-on-solana";
import "./orderbook/set-up";
import "./v4/tracer";
import "./v4/prices";
import "./v4/exits";
import "./v4/liquidation";
import "./v4/seats";
import "./v4/settings";
import "./v4/many-markets";
import "./v4/pool";
import "./v4/protection";
import "./v4/exits-ladder";
import "./v4/margin";
import "./v4/vault";
import "./v4/funding";
import "./v4/deposits";
import "./v4/sizing";
import "./v4/loss";
import "./v4/bots";
import "./v4/keeper-pass";
