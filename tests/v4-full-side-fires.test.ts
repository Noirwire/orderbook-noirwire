/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then the
 * trigger passes over a side of the book that holds 1,024 orders, sixteen stops crossed
 * at once (`tests/v4/full-side-fires.ts`). It runs only through
 * `make test-full-side-fires`.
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
import "./v4/full-side-fires";
