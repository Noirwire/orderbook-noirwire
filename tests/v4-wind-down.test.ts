/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then a
 * market whose feed died wound down at one price and settled seat by seat
 * (`tests/v4/wind-down.ts`). It runs only through `make test-wind-down`.
 */
import "./v4-story";
import "./v4/wind-down";
