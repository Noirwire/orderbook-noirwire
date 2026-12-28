/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then an
 * order with eight exits on a market with an extension and a house seat, its position
 * claimed in the pool, against fifteen makers, then an isolated and a cross taker with
 * eight exits against eight makers at twelve slots in isolated margin
 * (`tests/v4/fifteen-makers.ts`). It runs only through `make test-fifteen-makers`.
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
import "./v4/fifteen-makers";
