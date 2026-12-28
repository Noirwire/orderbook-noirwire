/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then the
 * crediting duty over deposits from the base chain, with claims for keys that hold no
 * seat, one credited once its owner holds a seat and one paid back
 * (`tests/v4/deposit-claims.ts`). It runs only through `make test-deposit-claims`.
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
import "./v4/deposit-claims";
