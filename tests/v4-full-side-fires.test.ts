/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then the
 * trigger passes over a side of the book that holds 1,024 orders, sixteen stops crossed
 * at once (`tests/v4/full-side-fires.ts`). It runs only through
 * `make test-full-side-fires`.
 */
import "./v4-story";
import "./v4/full-side-fires";
