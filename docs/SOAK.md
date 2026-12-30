# Soaking the mainnet build on devnet

The soak runs the program mainnet will get (the `check-mainnet` build) on devnet for 72 hours, at a program id of its own, with every bot: the crank, the keeper, the session bot, the inbox crediting bot, the sim's house maker and its takers. It proves the hosted path end to end: the current layout as the live exchange runs it, the move to the next layout with an abort first, each feature switched on alone, the new markets, the price incidents, a pause and a wind-down. `make rehearse-migration` (`docs/REHEARSAL.md`) proves the move on the local network; the soak proves it on MagicBlock's devnet rollup.

The `soak-*` targets are the rehearsal's profile under the network name `soak`: the mainnet profile, devnet's genesis, MagicBlock's devnet rollup and public custody. The scripts name every file after the network, so the soak's keys are `.keys/soak-<name>.json`, its description `.keys/soak-deployment.json` and its one-shot records `.keys/soak-sent-<program id>.json`. Nothing the soak does reads or writes another deployment's files.

## What every soak target does first

- **Keys.** No soak target makes a key. Each needs the program key and the keys its script would otherwise make, and while one is missing it stops and prints, for each, the line that makes it: `solana-keygen new -o .keys/soak-<name>.json`.
- **The network.** Each target that sends, or starts a bot, reads the genesis of `SOAK_SOLANA_URL` (devnet's public RPC unless set) and stops unless it is devnet's. It never prints that address, which may carry a provider's key. The scripts check the genesis again before they send.
- **The program.** As on the rehearsal, every script refuses to send unless the program at the soak's id is, byte for byte, `target/mainnet/<id>/noirwire_orderbook.so`.
- **The layout.** `soak-smoke`, `soak-drills`, `soak-owner-actions`, `soak-access`, `soak-fund`, `soak-faucet` and `soak-market-status` speak the current layout only, so they run before the move. After the switch, the admin's steps go through `make soak-next-admin`.

`soak-down` reads no network: it only stops processes on this machine. `soak-sim` sends nothing: it prints a command for the sim's repository.

## Before spending SOL: the local proofs

```sh
make rehearse-migration SEATS=1000 SEED=1
make rehearse-migration SEATS=1000 SEED=2
make test-wind-down
make test-fifteen-makers
make test-full-side-fires
```

Each must pass. They run on the local network and cost nothing.

## Keys

```sh
mkdir -p .keys && chmod 700 .keys
solana-keygen new -o .keys/soak-program.json
solana-keygen new -o .keys/soak-admin.json
solana-keygen new -o .keys/soak-deployer.json
solana-keygen new -o .keys/soak-buffer.json
solana-keygen new -o .keys/soak-gate.json
solana-keygen new -o .keys/soak-oracle.json
solana-keygen new -o .keys/soak-keeper.json
solana-keygen new -o .keys/soak-mint-USDC.json
solana-keygen new -o .keys/soak-crank.json
solana-keygen new -o .keys/soak-smoke-a.json
solana-keygen new -o .keys/soak-smoke-b.json
solana-keygen new -o .keys/soak-faucet.json
solana-keygen new -o .keys/soak-session.json
solana-keygen new -o .keys/soak-inbox-credit.json
ID=$(solana-keygen pubkey .keys/soak-program.json)
```

- `soak-program`: its public key is the program id. Every target needs it.
- `soak-admin`: the program's upgrade authority and the exchange's admin. `soak-deploy`, `soak-setup` and every admin step. Holds 0.5 SOL.
- `soak-deployer`: pays the deploy (`soak-deploy`). Holds the rent plus 1 SOL until the deploy ends.
- `soak-buffer`: the upload's buffer, kept so a stopped upload resumes (`soak-deploy`).
- `soak-gate`, `soak-oracle`, `soak-keeper`, `soak-mint-USDC`: `soak-setup` names them in the exchange; the keeper key owns the keeper's seat and the mint key is the soak's test USDC, which the admin mints.
- `soak-crank`, `soak-session`, `soak-inbox-credit`: the bots of those names (`soak-bots`). The inbox bot needs a little SOL on Solana for the refunds it pays.
- `soak-smoke-a`, `soak-smoke-b`: the smoke's two traders (`soak-smoke`); the drills trade as them.
- `soak-faucet`: the faucet `soak-faucet` names, which funds the sim's takers (`soak-sim`). On Solana it also pays the fee and rent that make each sim withdrawer's balance show in the rollup, once per owner, so it holds about 0.0068 SOL there for each withdrawer the sim runs (`WITHDRAWERS`): the rent of the owner's token account when it has none (165 bytes, 0.00203928 SOL), of its balance account (72 bytes, 0.001392 SOL) and of the delegation record and metadata the delegation program keeps for that balance (96 and 125 bytes, 0.00155904 and 0.00176088 SOL), and a 0.000005 SOL fee. The delegation's rent comes back to the faucet only if the balance is undelegated.

## What it costs

At today's build size, 1,966,976 bytes, `solana rent` on devnet gave 5.07 SOL for the program's data. `soak-deploy` reads and prints the figure for the build it makes.

| Step                                                                                         | Where                           | SOL                                                  |
| -------------------------------------------------------------------------------------------- | ------------------------------- | ---------------------------------------------------- |
| `soak-deploy`: the program's rent                                                            | Solana, locked                  | about 5.07                                           |
| `soak-deploy`: the program account and the fees                                              | Solana                          | about 0.025                                          |
| `soak-setup`: fees, accounts and the exchange's float of 0.2 SOL                             | Solana and the rollup           | 0.5, from the admin                                  |
| `soak-float-topup`                                                                           | the rollup, into the float      | 0.25                                                 |
| The next layout's accounts: pool pages, heaps, books, tapes, risk pages, eleven markets      | the rollup, paid from the float | about 0.215 at 2,048 seats, 0.348 at the full 34,492 |
| The deposit inbox and its token account                                                      | Solana                          | about 0.018                                          |
| The house maker and ten takers: seats, deposits, token accounts, fees                        | Solana                          | about 0.02 each, 0.25 in all                         |
| The sim's withdrawers: each owner's token account, balance account and its delegation        | Solana, from the faucet         | about 0.0068 each                                    |
| The bots' fees: their calls on the rollup cost nothing, the inbox bot's refunds pay Solana's | Solana                          | 0.1                                                  |
| Margin for retries                                                                           | Solana                          | 0.2                                                  |

About 6.5 SOL in all, rounded up, and 0.0068 more for each withdrawer the sim runs; for a full seat table, top the float up by 0.4 instead of 0.25. The program rent comes back only if the admin closes the program, and a closed id can never be used again; the float's rent comes back when the accounts it paid for are closed; the rest is fees or stays in the test wallets.

The deployer needs the rent plus 1 SOL, and `soak-deploy` refuses below that. While the upload runs the buffer holds as much as the rent, and its SOL moves into the program's data as the deploy ends, so the deployer's need peaks at about one rent. Should the program's data be funded before the buffer is drained, the peak would be twice the rent for a moment, about 10.2 SOL: fund the deployer 11 SOL to cover that too.

## The 72 hours in order

Switch each thing on only once the one before has run clean for at least 4 hours. Write down the time of every step.

### Hours 0 to 6: deploy, set up, the crank alone

1. Fund the deployer (the rent plus 1 SOL, or 11 SOL) and the admin (0.5 SOL) from your own wallets.
2. Deploy:

   ```sh
   make soak-deploy
   ```

   It builds the mainnet program for the soak's id, prints the program file and its bytes, the rent it locks and what the deployer and its buffer hold, refuses below the rent plus 1 SOL, deploys as `docs/LAUNCH.md` step 6 does, and prints the program as devnet shows it: its id, its authority (the admin's address) and its data length. A stopped upload resumes when run again. Locks the rent.

3. `make soak-status`: `program bytes` names the build, the exchange is not set up.
4. Set up the current layout, then top up the float, which is short of what the next layout's accounts take:

   ```sh
   make soak-setup INSURANCE_USDC=3000 KEEPER_DEPOSIT=200
   make soak-float-topup KEYFILE=<a funded wallet's key file> AMOUNT=0.25
   ```

   The hosted rollup does not serve the custody token account, so the first setup run stops before it funds insurance and asks for `INSURANCE_FIRST_SEND=yes`. The soak's keys are new and no copy of them has funded insurance, so add it to that one run only, as `docs/LAUNCH.md` step 8 says.

5. The crank alone for 6 hours:

   ```sh
   make soak-bots BOTS=crank
   ```

   Read `target/soak/crank-health.json` and `target/soak/crank.log`: write down the largest oracle age and a typical one.

### Hours 6 to 30: the current layout with every bot

6. The keeper, then the market opened:

   ```sh
   make soak-bots
   make soak-setup INSURANCE_USDC=3000 KEEPER_DEPOSIT=200 RESUME_MARKET=yes
   make soak-smoke
   ```

   `make soak-bots` starts the crank and the keeper, and leaves the running crank alone.

7. The sim's house maker and ten takers. The sim funds each of its bots from the deployment's faucet, so give the deployment one that holds the maker's budget and every taker's deposit, then print the command:

   ```sh
   make soak-faucet AMOUNT=<whole tokens>
   make soak-sim
   ```

   Run the printed command in the sim's repository. Its `.env.devnet.local` gives the rest of its settings as for the rehearsal, and needs one seed for each market's house maker, then one for each taker. The sim logs the maker's owner key; list it as the market's maker, and leave the taker list off so the takers trade without each being listed:

   ```sh
   make soak-access ACCESS=show
   make soak-access ACCESS=seat SEAT_OWNER=<the maker's owner key> MAKER_MARKETS=0 TAKER_MARKETS=none BLOCKED=no
   make soak-access ACCESS=market MARKET=0 MAKERS=on TAKERS=off
   ```

   A seat the sim does not fund, such as a wallet traded by hand, gets test USDC with `make soak-fund OWNER=<its owner key> AMOUNT=<whole USDC>`.

8. Run 24 hours. Read `make soak-status`, `make soak-markcheck` and the health files.

### Hours 30 to 31: the price incidents, a pause and reduce-only, on the current layout

9. The drills, with the crank stopped (a price it syncs makes the drills' checks skips):

   ```sh
   make soak-down BOTS=crank
   make soak-drills DRILLS=guard-trip,stale-price,rebind
   make soak-bots BOTS=crank
   make soak-owner-actions
   ```

   In the owner actions, the step with one flipped signature byte must PASS.

10. A pause and reduce-only, each undone:

    ```sh
    make soak-pause PAUSED=yes APPLY=yes
    make soak-markcheck
    make soak-pause PAUSED=no APPLY=yes
    make soak-market-status STATUS=reduce-only APPLY=yes
    make soak-market-status STATUS=active APPLY=yes
    ```

### Hours 31 to 36: the move, an abort first

`docs/LAUNCH.md` ("Moving the exchange to the next layout") says what each step does, checks and refuses; these are its commands on the soak.

11. Whether the move can start, read only:

    ```sh
    make next-layout-preflight RPC=https://devnet-tee.magicblock.app SOLANA_RPC=https://api.devnet.solana.com PROGRAM_ID=$ID
    ```

12. Pause, let the keeper end one pass (its log gives the pass time), then stop the bots and the sim (`make devnet-stop` in the sim's repository):

    ```sh
    make soak-pause PAUSED=yes APPLY=yes
    make soak-down
    ```

13. Look, then freeze and run every step up to the switch:

    ```sh
    make soak-next-layout
    make soak-next-layout APPLY=yes CAP=<atoms>
    ```

14. The abort, then trading again on the current layout:

    ```sh
    make soak-next-layout APPLY=yes ABORT=yes
    make soak-bots
    make soak-markcheck
    make soak-pause PAUSED=no APPLY=yes
    make soak-smoke
    ```

    The abort reads back `layout current, still paused`. Start the sim again and trade for an hour. Every seat, balance, position and resting order must be as the freeze found them.

15. The move: step 12 again, step 13 again, then the switch, the point of no return:

    ```sh
    make soak-next-layout APPLY=yes ACTIVATE=yes CAP=<atoms>
    make soak-bots
    for page in 1 2 3 4 5 6 7 8; do make soak-pool-pages PAGE=$page TO_SLOTS=4400 APPLY=yes || break; done
    ```

    Write down the time from the pause to the first withdrawal paid on the next layout.

### Hours 36 to 58: features one at a time, the markets, the session and inbox bots

16. Still paused, what the unpause needs: the core, sessions with the sizing settings, new claims and the house maker's shared budget (`docs/LAUNCH.md` steps 17 and 19). Then the unpause:

    ```sh
    make soak-next-admin ACTION=features OPEN=core4 APPLY=yes
    make soak-next-admin ACTION=features OPEN=sessions APPLY=yes
    make soak-next-admin ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals> APPLY=yes
    make soak-next-admin ACTION=features OPEN=new_claims APPLY=yes
    make soak-next-admin ACTION=features OPEN=shared_budget APPLY=yes
    make soak-next-admin ACTION=shared-budget SEAT=<the house maker's seat> SHOW_CAP=<atoms> APPLY=yes
    make soak-markcheck KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC>
    make soak-pause PAUSED=no KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC> APPLY=yes
    ```

    Start the sim again with `HOUSE_MAKER_PROGRAM_LAYOUT=1` added to the command `make soak-sim` prints: its house maker then quotes every market from the shared budget. Run 4 hours.

17. Take profits and stop losses, then 4 hours with the sim's exit traders (`EXIT_TRADERS=3` added to the sim's command):

    ```sh
    make soak-next-admin ACTION=features OPEN=attached_exits APPLY=yes
    ```

18. The switches no bot drives, each alone. `make soak-next-admin ACTION=features OPEN=isolated_margin APPLY=yes`: no target here moves a seat to isolated margin, so this proves only that its bit opens and nothing else changes. Then the vault, run for two epochs.

    Its bit, the vault itself (closed, with the limits you type, each in atoms or seconds, inside the bounds of `docs/next-layout/04-vault.md` R18), its bootstrap, its door and its bot key. For the sim's depositor below, take the shortest epoch (`EPOCH_SECONDS=3600`), caps of at least 400,000,000 atoms (its seat holds 2,000 test USDC and it asks to deposit up to 15% of that) and a `FLOOR` no higher than `BOOT_EQUITY`, such as 1,000,000 atoms for both:

    ```sh
    make soak-next-admin ACTION=features OPEN=vault APPLY=yes
    make soak-next-admin ACTION=vault-init CAP_TOTAL=<atoms> CAP_HOLDER=<atoms> MIN_DEPOSIT=<atoms> FLOOR=<atoms> EPOCH_SECONDS=<seconds> IMPAIR_GRACE=<seconds> MARK_AGE=<seconds> APPLY=yes
    make soak-next-admin ACTION=vault-bootstrap FUNDER=$(solana-keygen pubkey .keys/soak-smoke-a.json) FUNDER_SEAT=<smoke-a's seat> BOOT_EQUITY=1000000 BOOT_LOCKED=1000000 FUNDER_KEY=.keys/soak-smoke-a.json APPLY=yes
    make soak-next-admin ACTION=vault-mode MODE=allowlist APPLY=yes
    make soak-next-admin ACTION=vault-bot BOT=<the bot's public key> APPLY=yes
    ```

    The bootstrap pays from the seat of the smoke's first trader, whose number `soak-smoke` printed in step 14, and its atoms never come out again. No target here trades the vault seat.

    Then start the sim again with `VAULT_DEPOSITORS=1` added, beside `HOUSE_MAKER_PROGRAM_LAYOUT=1`. Its depositor logs that the vault does not admit its owner key; allow that key:

    ```sh
    make soak-next-admin ACTION=vault-allow OWNER=<the depositor's owner key> ALLOWED=yes APPLY=yes
    ```

    No admin step closes an epoch: anyone may once its cutoff has passed, and the sim's depositor does. It asks for a deposit, closes the epoch at its cutoff, asks to withdraw, closes the next one and claims what it was paid, checking each close against the price it struck. Run at least 3 hours, then read `vault` in the sim's `/v1/stats`: two closes settled, the claim paid and no invariant failure.
19. The ten new markets, one at a time, each live only once it reads back, the crypto markets first:

    ```sh
    make soak-next-admin ACTION=create-market MARKET=<id> OPEN_INTEREST_CAP=<lots> APPLY=yes
    make soak-next-admin ACTION=heap MARKET=<id> APPLY=yes
    make soak-next-admin ACTION=market-ext MARKET=<id> APPLY=yes
    make soak-next-admin ACTION=market-status MARKET=<id> STATUS=active KEEPER_EVERY=<the keeper's> APPLY=yes
    ```

    The heap line runs again until it says the heap is full. Before the first stock or metal market goes active, the session key and its bot:

    ```sh
    make soak-next-admin ACTION=session-authority AUTHORITY=$(solana-keygen pubkey .keys/soak-session.json) APPLY=yes
    make soak-bots BOTS=sessions
    ```

    Then 4 hours with a stock market across its close and its open, which the session bot sends.

20. Funding, then the sizing bit:

    ```sh
    make soak-next-admin ACTION=features OPEN=new_funding APPLY=yes
    make soak-next-admin ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals>
    make soak-next-admin ACTION=features OPEN=sizing APPLY=yes
    ```

    `new_funding` only once every market with an extension has had its funding settings read. The sizing dry run prints every perp market against the settings, with `KEEPER_STEPS` the keeper's `lastPassSeconds` rounded up; open the bit only where it says every market fits. At a maintenance margin of 500 bp one may not (`docs/LAUNCH.md` steps 22 and 23): then the bit stays closed and that is written down. `group_caps`, `profit_wait` and `house_first` open the same way, one at a time, where the launch is to open them (`docs/next-layout/08-loss-bounds.md`).

21. The deposit inbox. `ACTION=inbox-setup` and `ACTION=inbox` are signed on Solana by the upgrade authority and the inbox admin, here the soak's admin key; the command prints them and no target here signs them:

    ```sh
    make soak-next-admin ACTION=inbox-setup SWEEP_TO=<the USDC token account sweeps pay> MIN_DEPOSIT=<atoms>
    make soak-next-admin ACTION=inbox OPEN=no MIN_DEPOSIT=<atoms>
    make soak-next-admin ACTION=inbox-mode MODE=1 APPLY=yes
    make soak-bots BOTS=inbox-credit
    make soak-next-admin ACTION=features OPEN=inbox_credit APPLY=yes
    make soak-next-admin ACTION=inbox OPEN=yes MIN_DEPOSIT=<atoms>
    ```

    Then deposits through the inbox, each marked (`make soak-next-admin ACTION=inbox-mark` prints the marks for the inbox admin) and credited to its seat. Run 4 hours.

### Hours 58 to 66: a pause and reduce-only on the next layout

22. Each undone:

    ```sh
    make soak-pause PAUSED=yes APPLY=yes
    make soak-markcheck KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC>
    make soak-pause PAUSED=no KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC> APPLY=yes
    make soak-next-admin ACTION=market-status MARKET=0 STATUS=reduce-only APPLY=yes
    make soak-next-admin ACTION=market-status MARKET=0 STATUS=active KEEPER_EVERY=<the keeper's> APPLY=yes
    ```

    The unpause is refused (306) until every running funding clock has settled since the pause: wait a minute and send it again.

### Hours 66 to 72: a wind-down, then the close

23. The loss settings, the wind-down's switch, then the wind-down of a stock or metal market whose feed has published nothing for `DEAD_AFTER` seconds, at a settlement price within its move band of its last mark. It cannot be undone.

    The program refuses the start with `WindDownEarly` (314) unless the market's session is open and every time its feed shows is `DEAD_AFTER` seconds old: the mark's, the source's, the bound oracle account's, the last incident's and the last change of session. A closed session is never silent and every close is recorded, so a market outside its hours cannot be wound down, and a feed that stops only outside its hours is live again at the open. Run the step inside the market's hours with the session bot running: a feed that stopped before today's open is silent from the open (`session_changed_at`), so with `DEAD_AFTER=3600` the start is possible an hour after the open, 10:30 New York time on a stock market. Name the market first: read the oracle account's newest publish time, and go on only when it is more than `DEAD_AFTER` seconds before now and before the last open. When hour 66 falls outside its hours, wait for its next open. When no stock or metal market has such a feed, this step does not run in the soak: write that down, and the wind-down is proved by `make test-wind-down` on the local network.

    ```sh
    make soak-next-admin ACTION=loss-settings PROFIT_WAIT=<seconds> DEAD_AFTER=3600 APPLY=yes
    make soak-next-admin ACTION=features OPEN=wind_down APPLY=yes
    make soak-next-admin ACTION=wind-down MARKET=<id> PRICE=<settlement price, in the mark's units>
    make soak-next-admin ACTION=wind-down MARKET=<id> PRICE=<settlement price, in the mark's units> APPLY=yes
    ```

    The dry run prints what users are told; it does not read the feed's silence, so a `WindDownEarly` on the last line means a time above is younger than `DEAD_AFTER`: wait and send it again. The read-back gives the price, the short lots and the seats left to settle, which the keeper then settles. Every seat then withdraws; the traders send their own withdrawals, since no target here withdraws from a seat on the next layout. What a withdrawal paid into an owner's token account in the rollup goes on to Solana with `make soak-exit KEYFILE=<the owner's key file> AMOUNT=<tokens> FROM=rollup`, which sends no seat withdrawal of its own.

    The session bot and the crank leave a wound-down market alone: the session bot says once that it is wound down and sets nothing on it, and the crank stops syncing it and no longer alerts on its silent feed, so neither holds an alert for it and the ping at the end of the soak is not held by it.

24. The close:

    ```sh
    make soak-down
    solana program show --buffers --buffer-authority $(solana-keygen pubkey .keys/soak-deployer.json) --url https://api.devnet.solana.com
    ```

    Stop the sim (`make devnet-stop` in the sim's repository). Close any buffer it lists, paying its SOL back to the deployer, with `solana program close --buffers --authority .keys/soak-deployer.json --keypair .keys/soak-deployer.json --recipient $(solana-keygen pubkey .keys/soak-deployer.json) --url https://api.devnet.solana.com`, and write the figures down.

## Failure drills

Each is run once, on the next layout where it says so, and written down with its times and figures.

1. **A full pool page.** The soak cannot fill a page of 4,400 slots, so this runs on the local network:

   ```sh
   make test-v4
   ```

   Watch for the two cases `with the home page full refuses a new pool position by the pool's own error and changes nothing, while a liquidation, a cancel, a withdrawal, a close and a reduce of the seat land` and `lets a liquidation takeover use a page's reserve that refuses every ordinary claim, one reserve slot per seat at a time, marks that slot until it is given back, and refuses a takeover once no slot is free at all`. It passes when the target exits 0 with both passing. On the soak, `make soak-pool-pages` reads each page's supply, and no page may read low at the end without the keeper having alerted on it.

2. **The keeper down for 30 minutes**, on the next layout with the house maker and takers trading:

   ```sh
   make soak-down BOTS=keeper
   # wait 30 minutes
   make soak-bots BOTS=keeper
   ```

   Nothing liquidates or fires an exit or a stop while it is down. Watch `target/soak/keeper.log` and `target/soak/keeper-health.json` from the start: the first sweep's `lastPassSeconds`, the liquidations and fires it sends, and any `ALERT`. Then read `make soak-status`. It passes when the first sweep ends within its deadline, every seat under maintenance is liquidated and every crossed exit fired within 2 sweeps, no `ALERT` stands after the second sweep, no shortfall goes unexplained, and custody holds at least the booked sum.

3. **A rollup restart.** No target restarts the rollup. Run the drill when MagicBlock restarts its devnet rollup, or make the same outage for the bots by cutting this machine's network for 5 minutes. The crank and the keeper exit after their give-up counts (`CRANK_GIVE_UP`, `KEEPER_GIVE_UP`), and nothing on the soak restarts them. When the network or the rollup is back:

   ```sh
   make soak-bots BOTS="crank keeper sessions inbox-credit"
   make soak-status
   make soak-markcheck
   ```

   A bot still running is left alone. Watch each bot's log and health file. It passes when the crank and the keeper said why they stopped, every bot runs again with no key or checkpoint made anew, every mark is fresh within one minute, `make soak-markcheck` says a resume is safe, no `ALERT` stands after the second sweep, and every seat, balance, position and resting order reads as before the outage except for what traded.

## The bots

`make soak-bots` starts the bots `BOTS` names in the background, the crank and the keeper unless it names others; `sessions` and `inbox-credit` serve the next layout's features only and start only when named. A bot whose recorded pid still runs it is left alone, so the command is safe to repeat. `make soak-down` stops every bot it started, or those `BOTS` names, by the pid it recorded, and only while that pid still runs that bot's script.

| Bot            | Key                            | Health file                            | Log                            |
| -------------- | ------------------------------ | -------------------------------------- | ------------------------------ |
| `crank`        | `.keys/soak-crank.json`        | `target/soak/crank-health.json`        | `target/soak/crank.log`        |
| `keeper`       | `.keys/soak-keeper.json`       | `target/soak/keeper-health.json`       | `target/soak/keeper.log`       |
| `sessions`     | `.keys/soak-session.json`      | `target/soak/sessions-health.json`     | `target/soak/sessions.log`     |
| `inbox-credit` | `.keys/soak-inbox-credit.json` | `target/soak/inbox-credit-health.json` | `target/soak/inbox-credit.log` |

Each pid is in `target/soak/<bot>.pid`. Any setting a bot reads passes through on the command line, for example `make soak-bots BOTS=keeper KEEPER_FLOAT_FLOOR_LAMPORTS=50000000` for an alert while the float is under 0.05 SOL. `ROLLUP_SPEND_ALERT_PER_HOUR` stays unset, so a bot alerts at any fall in its fee payer's balance on the rollup, which should never fall.

## Pass or fail

| Measure                                                                                                          | Read from                                                                                                                               | Passes when                                                                                                                                      |
| ---------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| Compute of the costliest calls: an order filling 8 makers, a liquidation range, a fire pass, `reconcile_scan_v4` | the rollup's transaction logs                                                                                                           | every call is under 1,400,000 units, near the figures of `docs/next-layout/README.md` 5.1                                                        |
| Fills cut at 8                                                                                                   | an order crossing the whole book                                                                                                        | it ends with the step limit's remainder cancelled, never with an error                                                                           |
| Exits                                                                                                            | each exit trader's take profits and stop losses against the trigger book and its fills                                                  | every exit placed is listed, and each fires once, at its price                                                                                   |
| Money                                                                                                            | `make soak-status`, the keeper's health file (`settleSeatsLeft`, the shortfall counters), the seats' sum against the meter's booked sum | custody holds at least the booked sum at every read, no shortfall goes unexplained, no seat gains or loses an atom against the smoke's own books |
| Liquidations                                                                                                     | the keeper's log                                                                                                                        | every seat under maintenance is liquidated within 2 sweeps, none is left below zero, insurance is not drained                                    |
| Oracle ages                                                                                                      | the crank's health file                                                                                                                 | the largest age stays under 10 s and no round fails                                                                                              |
| Rollup fees                                                                                                      | `rollupFees` in each health file                                                                                                        | nothing is spent; a charge is written down                                                                                                       |
| Wind-down                                                                                                        | the wind-down, then the withdrawals                                                                                                     | every seat withdraws, the market settles, custody pays exactly what the seats were paid                                                          |
| Keeper pass                                                                                                      | `lastPassSeconds` in the keeper's health file                                                                                           | within the time `keeper_steps` allows (`docs/next-layout/08-loss-bounds.md` 2.2)                                                                 |
| Bots                                                                                                             | the four bots                                                                                                                           | all running with no restart, and no `ALERT` standing at the end                                                                                  |

The soak fails on any one of: a call over the compute ceiling, an atom of difference, an exit missing or fired twice, a seat that cannot withdraw, an `ALERT` left standing, an abort that does not give everything back, an oracle age near 10 s.
