/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then the
 * crediting duty over deposits from the base chain, with claims for keys that hold no
 * seat, one credited once its owner holds a seat and one paid back
 * (`tests/v4/deposit-claims.ts`). It runs only through `make test-deposit-claims`.
 */
import "./v4-story";
import "./v4/deposit-claims";
