/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then the
 * debts takeovers and settlements leave on legs that may still act, with the compute
 * they take (`tests/v4/debt-marks.ts`). It runs only through `make test-debt-marks`.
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
import "./v4/debt-marks";
