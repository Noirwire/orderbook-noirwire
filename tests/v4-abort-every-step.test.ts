/**
 * The move to the next layout aborted at every boundary between its steps
 * (`tests/v4/abort-every-step.ts`), on the exchange the order book's own set-up leaves.
 * It runs on its own, with `make test` and the exchange float of the next layout's
 * stories: `STORY_EXCHANGE_FLOAT_SOL=4 make test
 * TESTS=tests/v4-abort-every-step.test.ts`.
 */
import "./orderbook/exchange-on-solana";
import "./orderbook/set-up";
import "./v4/abort-every-step";
