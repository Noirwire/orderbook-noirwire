/**
 * The next layout's story from an empty network up to the bots, in the order its parts
 * build on each other. Every story that goes further imports this first and then its own
 * part. It runs nothing alone.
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
