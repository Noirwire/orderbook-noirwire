/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, and then the
 * deposit inbox's crediting bot killed and started again (`tests/v4/restart.ts`). It
 * runs only through `make test-restart`.
 */
import "./v4-story";
import "./v4/restart";
