/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, then the
 * trigger passes and the place calls beside a full side of the book
 * (`tests/v4/full-side-fires.ts`), then the compute of each kind of metered work
 * (`tests/v4/compute.ts`). Every measurement is a line `COMPUTE|label|units|ceiling`.
 * It runs only through `make test-compute`.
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
import "./v4/compute";
