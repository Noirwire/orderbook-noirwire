/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then an
 * order with eight exits on a market with an extension and a house seat, its position
 * claimed in the pool, against fifteen makers, then an isolated and a cross taker with
 * eight exits against eight makers at twelve slots in isolated margin
 * (`tests/v4/fifteen-makers.ts`). It runs only through `make test-fifteen-makers`.
 */
import "./v4-story";
import "./v4/fifteen-makers";
