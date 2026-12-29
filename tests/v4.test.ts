/**
 * The next layout, against the local network: the exchange set up as
 * the order book's story sets it up, then moved to the next layout, with a second
 * perp market whose price feed stores five decimals; then markets read from price
 * accounts of three and five decimals, whose risk rows follow every sync; then seats
 * cancel and withdraw on it, and the operator closes, pauses and opens it again; then
 * seats under maintenance are liquidated, a gap's bad debt is paid and covered, and
 * funding is applied and settled through the risk rows; then new wallets open, take
 * seats, trade, move balances and close on it; then the operator changes a market's
 * margins, its minimum order and its access lists, and a seat holding a market whose
 * risk row is stale is liquidated on another, the stale leg counted at its edge, before a
 * sync cures the row; then risk pages 1 to 6 are created and a seat trades markets on four
 * of them, naming exactly the pages its markets need; then the pool pages and the
 * sidecar are created, and a seat holds positions on more than four markets, its fifth
 * and later kept in pool slots that are claimed and given back; then a perp market's
 * trigger heap is created and seats set stop losses that anyone fires once the mark
 * crosses, then up to eight exits a position, some sent with the order; then a seat holds a market in isolated margin, funds and draws on its
 * bucket, and closes; then anyone sweeps the shortfall through the custody meter, an
 * order that would claim a slot waits for `new_claims`, and deposits paid into the inbox
 * on Solana are credited to their seats or refunded; then a market is sized against the
 * insurance fund. It is one story, and no part runs alone.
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
import "./v4/release";
