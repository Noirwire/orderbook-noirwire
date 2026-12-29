/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then a
 * seat with a leg on a closed market liquidated by the keeper's account-wide pass
 * (`tests/v4/closed-leg.ts`). It runs only through `make test-closed-leg`.
 */
import "./v4-story";
import "./v4/closed-leg";
