/**
 * The next layout's skeleton, against the local network: the exchange set up as
 * the order book's story sets it up, then moved to the next layout, with a second
 * perp market whose price feed stores five decimals; then markets read from price
 * accounts of three and five decimals, whose risk rows follow every sync. It is one
 * story, and no part runs alone.
 */
import "./orderbook/exchange-on-solana";
import "./orderbook/set-up";
import "./v4/tracer";
import "./v4/prices";
