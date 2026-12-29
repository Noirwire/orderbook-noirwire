/**
 * The next layout's story as `tests/v4.test.ts` tells it, up to the bots, then the
 * trigger passes and the place calls beside a full side of the book
 * (`tests/v4/full-side-fires.ts`), then the compute of each kind of metered work
 * (`tests/v4/compute.ts`). Every measurement is a line `COMPUTE|label|units|ceiling`.
 * It runs only through `make test-compute`.
 */
import "./v4-story";
import "./v4/full-side-fires";
import "./v4/compute";
