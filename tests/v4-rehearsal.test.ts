/**
 * The move to the next layout rehearsed on a clone of the live exchange's shape, with
 * an abort drill first (`make rehearse-migration`, docs/REHEARSAL.md). It builds its
 * own exchange on the local network, so it runs alone and never beside another story.
 */
import "./orderbook/exchange-on-solana";
import "./v4/rehearsal";
