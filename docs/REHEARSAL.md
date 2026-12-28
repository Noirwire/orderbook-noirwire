# Rehearsing the move to the next layout

`make rehearse-migration` runs the move from the current layout (`NWX3`) to the next one (`NWX4`) on the local network, on an exchange built to the live one's shape and filled with seats in every state the current layout allows. It runs an abort first and then the whole move, and checks every account and every seat's money at each point. `docs/LAUNCH.md` ("Moving the exchange to the next layout") is the runbook for the real move; this is the practice run before it. It is not the `rehearsal-*` targets, which send to the rehearsal deployment on devnet: this one never leaves the local network.

It is a shape clone, not a copy. The live seat ledger, books and trigger books are sealed: nobody outside the rollup can read their bytes, so nobody can copy them. The rehearsal records what the live exchange shows in public, builds an exchange of the same shape on the local network, and fills it with a seeded population it draws itself. It proves the move on that exchange. It does not prove the move on the live seats' exact bytes.

## What it proves

On an exchange with the live seat capacity, the live perp market's settings and mark, and a few hundred seats in every state:

1. **The abort gives everything back.** The move is frozen, run for a number of calls the seed picks, then aborted. Every account the exchange had (exchange, ledger, statistics, market, book, tape, price feed, trigger book, each custody account and every trader's view) is byte for byte as before the freeze, except the exchange's lamports and the trigger book, where only the dropped take profits and stop losses are gone and every record left is unchanged. Every seat's collateral, balances and positions are equal to the atom. Every account the move created is closed and its rent is back on the exchange. After the unpause every seat can withdraw, every seat with the margin for it can place an order, and one withdrawal and one trade are sent.
2. **The whole move keeps every atom.** The move runs again from a fresh freeze, through the move tool's own decisions (`nextMove`, `recordShows` and the census call size in `ops/next-layouting.ts`), with one heap growth call sent by a run that stopped before reading it back and the rest resumed from the program's record, and the meter step sent a second time. The record's booked sum equals the sum computed from the seats here, and the meter shows it. Custody holds at least that. After the switch:
   - every account the exchange had is byte for byte as before, except the exchange's layout word and lamports and the dropped take profits and stop losses;
   - every seat's collateral, balances, positions and resting order counts are equal, so no seat gained or lost an atom, the fee and insurance seats included;
   - the next layout's statistics carry the old counts;
   - every feature bit is off, and an order of the current layout is refused (`LayoutAlreadyActive`), as is an abort (`LayoutNotActive`).
3. **The next layout works on the moved seats.** One withdrawal is paid right after the resume. Then, with the core and pool slot bits on, the keeper's account-wide pass liquidates every seat below maintenance and below zero, a position is closed with a reduce-only order into the old book, the makers cancel their resting orders, and every seat withdraws its free collateral (all of it when flat) and its second token. Custody pays out exactly what the seats were paid, and a seat with a position has nothing more free after it.

It also times every step and counts its lamports (below).

## What it cannot prove

- **The live seats' bytes.** The population is drawn, not copied: how many seats are in use, their sizes, prices, orders and which places in the table they take. A state the live ledger holds that the population does not draw is not rehearsed. The population holds every state the current layout allows: empty, flat, long, short, resting orders on both sides at many prices, take profits and stop losses, keys replaced over an armed stop loss, a balance of a token that is not the collateral, pending funding, below maintenance and below zero, the fee seat with fees, the insurance seat with its fund and a keeper's seat.
- **The live program.** It runs the local test build, which carries the instructions that write a price. The facts record the live program's hash; compare it with the build you will deploy. The rehearsal does not.
- **The live price source and tokens.** The clone's market is bound to no price source and the local oracle key publishes its mark. The tokens are local mints, and a second, sealed token is registered to carry the balance the meter does not book, whether or not the live exchange has one. The quote guard (the USDC price check) is not set up.
- **The live statistics and tape.** They start at zero and hold only what the population did.
- **Mainnet time and fees.** The seconds and fees are the local network's. The number of calls is the same as on mainnet for the same seat capacity and perp markets; the time is not.
- **More than one perp market.** The clone builds the facts' first perp market alone.

## How to run it

1. Record the facts of the exchange, read only:

   ```sh
   make rehearse-facts RPC=<the rollup endpoint> SOLANA_RPC=<the Solana endpoint>
   ```

   `PROGRAM_ID=<id>` when it is not the repository's; `OUT=<file>` to write somewhere other than `target/rehearsal/facts.json`. It loads no key and sends nothing. It takes no arguments, and it refuses to run if any setting names a key file. Where the endpoint does not serve an account (the sealed ledger, book and trigger book), the facts say so and leave that figure out.

2. Rehearse on the local network:

   ```sh
   make rehearse-migration FACTS=target/rehearsal/facts.json
   ```

   Without `FACTS` it uses `tests/fixtures/rehearsal-facts.json`, a sample shaped like the live exchange: one SOL perp market at its launch settings and 8,192 seats. `SEATS=<n>` sets the population (256 by default) and `SEED=<n>` the draw (1 by default). `REPORT=<file>` writes the report somewhere other than `target/rehearsal/report.json`.

It prints its plan first (the facts, the clone, how many seats of each kind) and refuses any network but the local one before anything runs. Then it starts a fresh local network, as `make test` does, so it never runs beside another story. The same facts, seed and seats draw the same population; the seats may take other places in the table, since they are seated in parallel.

A seed that finds a failure is kept and run again until the failure is fixed. Run a few seeds and one larger population (`SEATS=1000`) before the window; the population is limited by the market's open interest cap, and the plan says so when a draw would pass it.

## How to read the report

The run prints `MOVE` lines when it ends, and writes the same as JSON to the report file:

- `population`: the seats of each kind.
- `abortedAfterCalls`: the calls the abort drill sent before the abort.
- `rentNotReturnedAfterTheAbort`: the exchange's lamports before the drill less after the closes. Zero or less means all the rent came back.
- `heapCallsAcrossTheStop`: the heap growth calls of the whole move, the one sent by the stopped run included. It equals the steps the heap takes, so no call was lost or repeated.
- `abortDrill` and `move`: for each step its `calls`, `seconds`, `rent` (lamports the exchange's float paid; negative when it was paid back) and `fees` (lamports the admin paid), then the `total`, and `longestOutageSeconds`: for the drill, from the pause to the unpause; for the move, from the pause to the first withdrawal paid on the next layout, the longest time no seat could withdraw.

Read `move.total.calls` against the call count `docs/LAUNCH.md` gives for the window at that seat capacity, and `move.total.rent` against the rent it says to fund. A failed check names the account, the seat or the figure that differs: `seat 12 collateral: "100" became "99"`, `ledger: bytes changed from byte 4096`, or the step and the program's error. Any difference is a reason not to start the window.
