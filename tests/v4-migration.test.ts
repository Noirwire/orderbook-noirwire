/**
 * The move to the next layout through the admin's steps, against the local network:
 * the exchange set up as the order book's story sets it up, then paused, frozen, built,
 * counted and switched, with an abort on the way. It runs on its own, beside
 * `tests/v4.test.ts`, whose stories start from the test seam that moves the exchange in
 * one call: the steps leave the pool, the sidecar, each perp market's heap and its
 * extension in place, which those stories create themselves.
 */
import "./orderbook/exchange-on-solana";
import "./orderbook/set-up";
import "./v4/migration";
