/**
 * What the liquidation story needs in place before the exchange moves to the next
 * layout, where no seat can be opened and no market's settings changed: its seats,
 * funded, and `PERP`'s shares of penalties and fees for the insurance seat. Each seat's
 * collateral is chosen so the story's numbers come out whole; the story derives them.
 */
import { admin, instructions, rollup, send } from "../support";
import {
  PERP,
  USD,
  fundedTrader,
  limits,
  type Trader,
} from "../orderbook/world";

/** `PERP`'s settings with half of each liquidation penalty and a fifth of each taker fee going to the insurance seat. */
export const PERP_WITH_SHARES = limits({
  liqInsuranceShareBps: 5_000,
  feeInsuranceShareBps: 2_000,
});

/**
 * `UNFINISHED`'s settings. At the defaults one interval moves the funding index by at
 * most 150,000 * 10 * 2 / (10,000 * 28,800), about a hundredth of an atom; at the
 * largest cap the program takes, 100 bps, over 20 seconds it can move it by a whole one.
 */
export const UNFINISHED_LIMITS = limits({
  fundingInterval: 20n,
  fundingCapBps: 100,
});

/**
 * Collateral, in atoms. Every long buys on `PERP` at 144,000 and pays the 5 bps taker
 * fee on what it buys:
 * - `longA`, 100 lots: 2,887,215 less 7,200 is 2,880,015, at five times leverage
 *   (14,400,000 / 2,880,015), and exactly at maintenance at a mark of 121,263.
 * - `paused`, 100 lots: 2,893,200 less 7,200 is 2,886,000, exactly at maintenance at
 *   121,200.
 * - `crossed`, 100 lots, then 100 lots sold on `UNFINISHED` at 150,000 for a fee of
 *   7,500: 3,514,700 less both fees is 3,500,000.
 * - `gapped`, 10 and 50 lots: 390,720 less 720 is 390,000, and 1,803,600 less 3,600 is
 *   1,800,000, owing 50,000 and 400,000 once the mark is 100,000.
 */
export const LIQUIDATION_COLLATERAL = {
  maker: 50n * USD,
  liquidator: 100n * USD,
  longA: 2_887_215n,
  paused: 2_893_200n,
  crossed: 3_514_700n,
  gapped: [390_720n, 1_803_600n] as const,
  funding: 5n * USD,
};

/** The story's seats: `maker` takes the other side of every entry, `liquidator` every takeover. */
export const seats = {} as {
  maker: Trader;
  liquidator: Trader;
  longA: Trader;
  paused: Trader;
  crossed: Trader;
  gapped: [Trader, Trader];
  funding: Trader;
};

/** Sets `PERP`'s shares and opens and funds the story's seats, on the current layout. */
export async function openLiquidationSeats(): Promise<void> {
  await send(
    rollup,
    instructions.updateMarket(admin.publicKey, PERP, PERP_WITH_SHARES),
    admin,
  );
  const collateral = LIQUIDATION_COLLATERAL;
  seats.maker = await fundedTrader(collateral.maker);
  seats.liquidator = await fundedTrader(collateral.liquidator);
  seats.longA = await fundedTrader(collateral.longA);
  seats.paused = await fundedTrader(collateral.paused);
  seats.crossed = await fundedTrader(collateral.crossed);
  seats.gapped = [
    await fundedTrader(collateral.gapped[0]),
    await fundedTrader(collateral.gapped[1]),
  ];
  seats.funding = await fundedTrader(collateral.funding);
}
