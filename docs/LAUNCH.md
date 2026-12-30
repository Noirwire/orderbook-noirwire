# Mainnet launch

How the operator takes the order book to mainnet, in order, and runs it afterwards. It is written for one person at one terminal. Every command is a Makefile target or a `solana` command, and every step says what to expect and when to stop. `SECURITY.md` ("Running a small mainnet market") says why each condition exists; this page says what to type.

What launches: one market, SOL-PERP (market 0, at most 5x, marked by MagicBlock's price oracle), USDC as the only token, invite-only through the access lists, a house maker with about 1,000 USDC, insurance of 500 USDC, small caps. SOL/USDC spot is not part of this launch (see the end).

Losing money is worse than being slow. If a step does not do what it says it should, stop there. Nothing below needs to be finished in one sitting except where it says so.

## How to read the commands

Run everything from the root of this repository, on the launch machine, in one shell. The folder `.keys` (git ignores it) holds every key and every file the launch writes. Commands that send to mainnet are the `mainnet-*` targets: each refuses unless you name the program with `MAINNET_PROGRAM_ID=$ID`, and unless the program on mainnet is, byte for byte, the build you made in step 5.

```sh
export MAINNET_ROLLUP_URL=https://mainnet-tee.magicblock.app
export MAINNET_VALIDATOR=MTEWGuqxUpYZGFJQcp8tLN7x5v9BSeoFHYWQQ3n3xzo
```

Those two name the private rollup the exchange is delegated to and the identity of its validator. Confirm both with MagicBlock before launch. The mainnet targets stop unless the endpoint reports that identity and serves mainnet's USDC mint, so a wrong pair is refused, not used.

From step 3 on, `ID` is the program id, the public key of `.keys/mainnet-program.json`:

```sh
ID=$(solana-keygen pubkey .keys/mainnet-program.json)
```

The Solana CLI can echo the keyed RPC URL in its own errors. Do not paste a CLI error anywhere (a chat, a ticket, a log), and clear the terminal's scrollback after a failed `solana` command.

Upgrading the live program to the next layout is under "The upgrade in stages" below.

`make mainnet-status` prints the whole status on the current layout, on the next layout (`NWX4`) and on an exchange frozen mid-move (`NWM4`): after its `deploy` line come the market, price, guard, shortfall and trigger book lines, and with `HEAP_RECORDS=yes` the heap check, which reads heaps on the next layout only. On the next layout the `deploy` line says only a build that runs `NWX4` may be deployed, so repair is forward only. On a frozen exchange it says `STOP, do not deploy`: finish or abort the move first; the command still prints everything, then exits non-zero. A layout word it does not know also prints `STOP` and exits non-zero. It does not print the cover or the feature bits: read the cover with `make mainnet-markcheck` and the bits as "The feature switches" says.

## 0. What you need

- On the launch machine: Node 26 (the version CI runs), Rust (picked up from `rust-toolchain.toml`), the Solana CLI 2.3.11 and Anchor 1.2.1 (`avm install 1.2.1`) to build, `make`, `git`, `openssl`, and Docker if you run the image (below).
- For the deploy, a Solana CLI at least as new as the cluster (`solana cluster-version` shows the cluster's). The build uses 2.3.11, which may be older than mainnet.
- A private Solana RPC with an API key (a paid plan). The public RPC rate-limits a launch. Its address goes in `.keys/mainnet-rpc-url`, written with an editor, one line. Never type it into a command: it would stay in the shell history.
- The admin hardware wallet, and a second one, tested. The upgrade authority's multisig (a Squads vault, signers on separate devices, a threshold no one person meets, a time lock).
- The infra repository (`infra-noirwire`) with its settings filled in: it runs the crank, the keeper and the services on the server.
- About 4.3 SOL for the deploy (step 4: the program's rent, 3.26 SOL at the rehearsal build's size, plus 1 SOL of margin), 0.5 SOL and 700 USDC for the admin key, and 1,000 USDC and a little SOL for the house maker.

## 1. Choose the numbers

Write these down before you start. Every one marked "same" must be the same on every run of the launch; setup refuses a different value once it has been used.

| Setting          | Starting value | What it is                                                                                                                                                             |
| ---------------- | -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `INSURANCE_USDC` | 500 (same)     | Whole USDC funded as insurance. The open interest cap and the position cap are sized from it. At 500 they are 18,518 and 3,703 lots (0.001 SOL each). Never under 300. |
| `KEEPER_DEPOSIT` | 200 (same)     | Whole USDC in the liquidation keeper's seat. See below.                                                                                                                |
| Maker capital    | 1,000 USDC     | What the house maker's seat holds.                                                                                                                                     |

The keeper's deposit pays the margin of a bankrupt position the keeper takes over. A full-cap position (3,703 lots, 3.7 SOL) at 5x needs 20% of its notional: 200 USDC covers one such takeover up to about 270 USDC per SOL. The keeper unwinds a position at once, so one takeover at a time is what to size for. Raise the deposit if you want room for two. The keeper checks it itself: its health file's `keeperDeposit` gives the seat's collateral, the margin of taking over the largest position any market's position cap allows (the most, across the markets, of the position cap times the mark times the initial margin) and `enough`, which is false while the collateral is under it. Read `enough` after every change of caps, and raise the deposit when it is false. The same file's `exposure` gives, for each market group, `lossAtGap` (what the group's open interest caps cost the insurance at their present marks when the group gaps by its planned gap), `room` (the group's share of the insurance as the launch funded it, plus all that has been spent, less what the group has spent) and `fits`, false when the loss is over the room: after insurance has been spent, or marks have risen, the caps that fitted at the last change may not fit now, and then the group's caps are lowered (`ACTION=update-market`). The room counts only the insurance the deployment recorded as funded, so it is a floor; with none recorded it is null.

`KEEPER_DEPOSIT` is the total the keeper's seat is given, not a one-time figure. Raise it on a later `make mainnet-setup` (before step 15, while the admin key is on this machine) and that run deposits the difference, once, under a pending record of its own like every send that moves money; a figure lower than the one recorded is refused. Every takeover that loses money shrinks the keeper's collateral for good, so watch it, and top it up before it cannot carry a takeover (see "Topping up the keeper's seat" under Day to day, which works after step 15 too).

Deposits have no configurable cap: a token takes deposits as soon as it is registered, and there is no setting to raise in stages. What bounds the risk is the open interest cap and the position cap, which stay. Only a token whose total supply in atoms is below the fixed technical ceiling `BALANCE_CAP` can be registered, so USDC is always well inside it. Keep the way out for users in mind (see the end): until more than the owner-signed exit exists, invite deposits only as fast as you could make them good. Insurance, once funded, cannot be withdrawn.

Check the maker's size against the position cap before you fund it. The cap applies to the maker like any seat: its position plus its resting orders on a side plus a new order must stay within 3,703 lots (3.7 SOL, about 555 USDC at 150 USDC per SOL). A quote level of 500 USDC is 3.3 SOL, so with the maker's position band of 250 USDC (1.7 SOL) a full level does not fit. Either lower the maker's quote size per level so that one level plus the band is within the cap (the infra repository's maker settings), or raise `INSURANCE_USDC`: the caps scale with it.

## 2. The release commit

Release from a named commit, on a clean checkout, and write the commit id down. The infra repository pins the same commit.

```sh
git fetch
git checkout --detach <commit>
git status --porcelain          # prints nothing
git rev-parse HEAD              # the commit you named
export COMMIT=$(git rev-parse HEAD)
make install
make check
make build && make unit
make test-audit
make audit
```

Stop if any of them fails. `make test-audit` starts a local network and runs the security audit's proofs that need one.

This paragraph applies only to the first upgrade that reads `owner_nonce`, from a build that does not. A build that already reads it writes those bytes, so they are not zero and are not checked: `git show <the deployed commit>:programs/noirwire-orderbook/src/view.rs | grep owner_nonce` prints lines when it does. Otherwise, before enabling an upgrade that reads `owner_nonce` from an existing view, inspect the former four padding bytes in every live view account. They are bytes 180 through 183, after the 16-byte header, 32-byte owner, 128 bytes of order keys and four-byte seat. Require all four bytes to be zero for every view. Stop the upgrade if any view cannot be inspected or has a nonzero byte.

Before enabling signed owner actions on the rollup that will run them, run `make rehearsal-owner-actions` on the rehearsal at the program id it will use. Its step "proof with one flipped signature byte" sends the correct text with one signature byte changed and must PASS, meaning the Ed25519 check refused it at instruction 0. If it FAILs because the send was accepted, that rollup does not verify precompile signatures: do not enable signed owner actions.
## 3. Keys

Create the keys before anything needs them, so you back them up before they hold anything. `.keys` stays on this machine and its backup is offline.

```sh
mkdir -p .keys && chmod 700 .keys
solana-keygen new --no-bip39-passphrase --outfile .keys/mainnet-program.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-admin.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-deployer.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-buffer.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-gate.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-keeper.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-crank.json
solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-oracle.json
(umask 077; openssl rand -hex 32 > .keys/mainnet-maker-seed)
node -e '
const { Keypair } = require("@solana/web3.js");
const { readFileSync, writeFileSync } = require("fs");
const seed = Buffer.from(readFileSync(".keys/mainnet-maker-seed", "utf8").trim(), "hex");
const key = Keypair.fromSeed(seed);
writeFileSync(".keys/mainnet-maker.json", JSON.stringify(Array.from(key.secretKey)), { mode: 0o600, flag: "wx" });
console.log("maker address", key.publicKey.toBase58());
'
ID=$(solana-keygen pubkey .keys/mainnet-program.json)
echo "program id $ID"
```

The program key prints a seed phrase once: write it on paper, keep two copies offline, and clear the terminal's scrollback. Then:

| File (in `.keys`)                     | What it does                                                                          | Holds                                                    | Keep                                                           |
| ------------------------------------- | ------------------------------------------------------------------------------------- | -------------------------------------------------------- | -------------------------------------------------------------- |
| `mainnet-program.json`                | its public key is the program id, and the program is created with it                  | nothing                                                  | offline, two copies. It cannot be replaced: a new key is a new program id and a new deployment |
| `mainnet-admin.json`                  | the program's first upgrade authority and the exchange's first admin                   | 0.5 SOL and 700 USDC, just in time                       | until step 15, then drained and deleted                        |
| `mainnet-deployer.json`               | pays the deploy                                                                       | about 4.3 SOL, mostly refunded                           | delete after step 6; an upgrade uses a fresh one (see "Shipping an upgrade") |
| `mainnet-buffer.json`                 | the deploy's upload buffer, kept so a failed deploy resumes instead of paying twice    | about 3.3 SOL while an upload is half way                | delete after step 6                                            |
| `mainnet-gate.json`                   | co-signs every view opening; the gate service holds the same file                      | nothing                                                  | offline copy. A stolen one can use up the day's views; rotate it with `update_exchange` |
| `mainnet-keeper.json`                 | owns the keeper's seat                                                                | the keeper's deposit, as collateral in the rollup        | offline copy                                                   |
| `mainnet-crank.json`                  | signs `sync_price` and `sync_quote`                                                   | nothing; do not fund it                                  | offline copy                                                   |
| `mainnet-oracle.json`                 | named in the exchange, powerless on the mainnet build, which has no instruction that writes a price | nothing                                      | keep it here so setup never makes another; do not copy it to a server |
| `mainnet-maker-seed`, `mainnet-maker.json` | the house maker's seat: the seed is what the maker service holds, the file is what these commands sign with | the maker's capital, as collateral in the rollup | offline copy of the seed. Never replace it once the maker holds money |
| `mainnet-inbox-credit.json`           | made at step 25 of the move to the next layout, not here: pays the fees of the deposit inbox's credits, claims and refunds, which anyone may send, and signs nothing else | a little SOL on Solana for the refunds' fees | offline copy. A stolen one can send only what anyone may |

Setup also writes `mainnet-sent-<program id>.json` (one-shot sends, so insurance cannot be sent twice), `mainnet-custody-nonce-USDC.json` and `mainnet-deployment.json` (public: the services read it). Back all of `.keys` up offline after every step that changes it. Losing the sent records can send insurance a second time, and insurance sent twice stays in the insurance seat for good.

Never use a key, seed, token or address that has been on a hosted service before. Generate everything for mainnet fresh, as above.

Create the Solana CLI's own settings for the deploy, so the private address never appears on a command line, and so no command can fall back to your default wallet (`Anchor.toml` names `~/.config/solana/id.json`, and a bare `solana program deploy` would pay with it and make it the upgrade authority):

```sh
(umask 077; printf 'json_rpc_url: "%s"\nwebsocket_url: ""\nkeypair_path: ".keys/mainnet-deployer.json"\ncommitment: confirmed\n' "$(cat .keys/mainnet-rpc-url)" > .keys/mainnet-solana-cli.yml)
```

## 4. Fund the two keys that hold money first

Send from your own wallet, to the addresses `solana-keygen pubkey .keys/mainnet-deployer.json` and `solana-keygen pubkey .keys/mainnet-admin.json` print:

- The deployer: the program's rent plus 1 SOL. Rent is the build's size times the cluster's rent per byte; after step 5, `solana -C .keys/mainnet-solana-cli.yml rent $(( $(wc -c < target/mainnet/$ID/noirwire_orderbook.so) + 45 ))` prints it. It is 3.26 SOL at the size of the rehearsal build (641,648 bytes, read from mainnet with `solana rent 641648 --url https://api.mainnet-beta.solana.com` on 2026-10-22), so fund the deployer about 4.3 SOL at that size; use the command's figure plus 1 SOL for your own build. The buffer's float returns to the deployer when the deploy ends.
- The admin: 0.5 SOL (the exchange's float is 0.2 SOL, the rest is fees) and `INSURANCE_USDC` plus `KEEPER_DEPOSIT` of USDC, 700 at the starting values. Send the USDC from your wallet app, which makes the token account.

Nothing else holds money yet. Do not fund the maker until step 11.

## 5. Build the program for its id

```sh
make check-mainnet DECLARED_ID=$ID
shasum -a 256 target/mainnet/$ID/noirwire_orderbook.so
```

Expect: `The mainnet build for <id> (<bytes> bytes) has sync_price, sync_quote and sync_price_v4 and no instruction that writes a price or exists only on a test network.` Stop on any other message. Write the sha256 down with the commit. For a second check, build the same commit on another machine and compare the sha256. The build is one file: copy that exact file to every host that needs it, never rebuild it for them.

If a `noirwire_orderbook-keypair.json` sits beside the program file in `target/mainnet/$ID`, delete it. The deploy below names the program's key explicitly, but nothing should leave a second one lying there.

## 6. Deploy

```sh
solana -C .keys/mainnet-solana-cli.yml program deploy target/mainnet/$ID/noirwire_orderbook.so \
  --keypair .keys/mainnet-deployer.json \
  --program-id .keys/mainnet-program.json \
  --upgrade-authority .keys/mainnet-admin.json \
  --buffer .keys/mainnet-buffer.json \
  --max-sign-attempts 100 \
  --with-compute-unit-price 10000
```

Add `--use-rpc` only if your RPC plan takes write transactions at this volume (the provider says; a plan that does not will refuse them). The upload is about 700 transactions.

Expect: `Program Id: <your id>`. Stop if the id differs: nothing may be done with a program at another address.

If the upload stops half way, run the same command again: the kept buffer resumes it. To give up and take the SOL back: `solana -C .keys/mainnet-solana-cli.yml program show --buffers`, then `solana -C .keys/mainnet-solana-cli.yml program close --buffers`.

When it ends, `solana -C .keys/mainnet-solana-cli.yml program show $ID` must name the admin key's address as `Authority`. Then delete the two files the deploy used up:

```sh
rm .keys/mainnet-buffer.json .keys/mainnet-deployer.json
```

## 7. Check what is deployed

```sh
make mainnet-status MAINNET_PROGRAM_ID=$ID
```

Expect the line `program bytes` to say `the build at .../target/mainnet/<id>/noirwire_orderbook.so`, the `upgrade authority` to be the admin key's address, and the exchange to be `not set up`. If `program bytes` says `NOT THE BUILD`, stop: what is on mainnet is not what you checked. Every later mainnet command makes this same check before it sends.

## 8. Set up the exchange

```sh
make mainnet-setup MAINNET_PROGRAM_ID=$ID INSURANCE_USDC=500 KEEPER_DEPOSIT=200 INSURANCE_FIRST_SEND=yes
```

A perp market is created and finalised before the next one is created, and the set-up refuses to create a perp market while another is created but not finalised: run it again for that market id first.

`INSURANCE_USDC` has no default on mainnet: without it (and with no insurance recorded) setup refuses. `INSURANCE_FIRST_SEND=yes` is needed on this first run only: the hosted rollup does not serve the custody token account, so nothing can show whether insurance was funded already, and the run asks you to say that no copy of these keys has funded it. Look at the admin's transactions first, answer yes on this one run, and never keep it in your shell or in later lines (once insurance is sent, the record with the keys stops the question). If a step of this run says `sync_price` or `sync_quote` was refused as "too old", start `make mainnet-crank MAINNET_PROGRAM_ID=$ID` on the launch machine in a second terminal, wait until it logs a `synced` round for market 0 and the USDC guard, stop it with Ctrl-C (the server's crank takes over in step 9) and run setup again.

The run ends at the mark check, which prints the mark, the reference and the cover and, because the hosted rollup does not serve custody, one `CAVEAT` line that the cover is sized from the insurance funded and that a resume will need `INSURANCE_HELD`. That caveat is not a failure: the run goes on and prints the description. If the mark check finds the market would be refused (a stale mark, a guard not passing, a shortfall, a cover under the cap) it says so in one line and still exits 0 without opening anything.

It does, in order, each step only if it is not done: the exchange at 5 new views a day, the USDC token, the ledger, SOL-PERP bound to MagicBlock's SOL/USD feed, the USDC guard bound to its USDC/USD feed, the first marks, funding, insurance, and the keeper's view opened and its seat taken by its first deposit. Each step prints `step: <name>`. It prints the deployment description as JSON at the end, and keeps it in `.keys/mainnet-deployment.json`. It leaves SOL-PERP reduce-only.

It is safe to run again. If a run stops, say after sending insurance, it tells you which record is pending and the answer to give: `INSURANCE_SENT=landed:<id>` if the transaction landed, `lost:<id>` if it did not. Look at the chain before answering; a wrong `lost` sends insurance twice. The same applies to `FUNDING_SENT`, `KEEPER_SEAT_SENT` and `KEEPER_DEPOSIT_SENT`.

Back up `.keys` offline now.

## 9. Start the crank and the keeper

The server is configured and updated by the infra repository: put the crank key, the keeper key, the gate key, the maker seed and the private RPC addresses in its secrets; set the program id, the rollup address, and the validator (the keeper needs no seat count: it sweeps the exchange's seat capacity, read from the exchange); point it at the program file `target/mainnet/$ID/noirwire_orderbook.so` and the deployment description `.keys/mainnet-deployment.json`; pin the order book commit to `$COMMIT`. Its README has the exact names. Then, from the infra repository:

```sh
make k3s-deploy
make k3s-status
make k3s-logs SERVICE=crank
make k3s-logs SERVICE=keeper
```

Mainnet's services run on k3s (the infra repository's `inventory/hosts.yml` lists them in `k3s_services` of box-a, and box-a's Docker `services` list is empty), so the infra repository's Docker targets (deploy, status, logs) do not reach them. `make k3s-deploy` ends only when every Deployment has rolled out (up to 5 minutes each, the sim up to 15), and it has no wait for the house maker to quote. Expect the crank and the keeper running with no restarts.

In the crank's log expect, once a round, each source's name, the age of its newest observation (the rollup's clock minus its publish time), what came of the round, and the market's status and price health or the guard's state. The first rounds must send `sync_price` and `sync_quote` successfully. In the keeper's log expect one line per sweep, and a line each time the table has grown (the keeper reads the seat capacity from the exchange every sweep).

The crank and the keeper hold the rollup's exchange, markets and price feeds in memory from websocket subscriptions (`ROLLUP_WS_URL`, in the settings table below), so in steady state they read almost nothing over RPC: the crank runs a round on every change to an account it watches (a new MagicBlock stamp is synced as it arrives) and at least every `CRANK_EVERY_MS`, and the keeper sweeps every `KEEPER_EVERY`. Every 10 seconds each reads every account once by hand and compares it with what the socket said; while MagicBlock's account, which publishes about ten times a second, says nothing for 2 seconds, or a change shows up in a read that the socket did not deliver within 1.5 seconds, they read every account by hand once a second until the socket speaks again. A socket that missed a change is a fault, not a quiet oracle: it prints a `rollup websocket fault` line, counts as a failed round or sweep so the process exits after the give-up and the supervisor restarts it, holds back the healthy ping, and subscribes again meanwhile.

Both processes exit non-zero after a run of failed rounds (`CRANK_GIVE_UP`, seconds, and `KEEPER_GIVE_UP`, sweeps, 6 by default). A silent oracle is not such a failure: the crank goes on, prints one `ALERT` that the oracle has published nothing for N seconds, a `RECOVERED` line when it is back, and repeats the alert every three minutes. The supervisor restarts them and tells your ntfy topic. Set `HEALTHCHECK_URL` for a dead-man's switch outside the server (a ping after each good round or sweep). The ping means healthy, not only alive: it is held back while an `ALERT` stands (the keeper's margin alert, a position the keeper could not close), as well as after a failed round or sweep, so the switch rings for those too. Alert the switch's contact the way you alert for a crash.

With one server there is one crank. `SECURITY.md` asks for a second, independent one on another provider, and the image below is for that. A launch without it fails safe, not loud: a market nobody syncs goes stale and refuses orders that add risk, but it stops being priced until the crank is back. Add the second one as soon as you can, and watch the dead-man's switch until you do.

## 10. Soak the price source

Before any money beyond the insurance and the keeper's deposit goes in, let the crank run for several hours (at least 6, across a busy hour of the market), and read how old each observation is when the rollup sees it:

```sh
make k3s-logs SERVICE=crank LINES=5000
```

The ages decide `max_age`, which the launch holds at 10 seconds (liquidation uses the same age and also needs every market it values to be healthy), because MagicBlock publishes about ten times a second with whole-second publish times. Write down the largest age and a typical one. Stop if ages come near 10 seconds, or if rounds fail: do not go on until you know why, and tell MagicBlock what you saw. Also check that the keeper's sweeps are running and none ended "stale price".

## 11. The house maker's seat, the dust round trip, then the capital

```sh
make mainnet-seat MAINNET_PROGRAM_ID=$ID SEAT=show
make mainnet-seat MAINNET_PROGRAM_ID=$ID SEAT=open
```

`show` prints the maker's address and that it has no view. `open` is signed by the gate key together with the maker's key and creates the maker's view; it holds no seat yet. The maker's seat is taken by its first deposit, below, at whichever index the table hands out.

Prove the way out with dust before any real amount goes in. Send the maker's address 1 USDC and 0.05 SOL from your wallet, then:

```sh
make mainnet-round-trip MAINNET_PROGRAM_ID=$ID KEYFILE=.keys/mainnet-maker.json AMOUNT=0.01
```

It moves 0.01 USDC from Solana into the rollup, deposits it to the maker (which takes the maker's seat, so the amount must be at least the exchange's minimum seat deposit, 0 unless you set one), withdraws it from the seat (which leaves it empty and gives the seat back, so the real deposit below takes a seat again), withdraws it from the seat, sends it on to the maker's USDC account on Solana, prints every signature and both balances, and fails unless the maker ends with at least what it started with. Write the signatures down.

Stop here if it fails. The tokens are not lost: `make mainnet-exit ... KEYFILE=.keys/mainnet-maker.json AMOUNT=0.01 FROM=rollup` finishes a run whose second step failed. There is no other route out: the token program's older two-step exit, which hands the owner's whole balance back to Solana before withdrawing it, is refused, because between the two steps anyone can delegate that balance to a validator nobody runs and freeze it. Until the exit completes on mainnet, the maker stays unfunded.

Then fund the maker. Send the maker's address 1,000 USDC and 0.05 SOL, then:

```sh
make mainnet-seat MAINNET_PROGRAM_ID=$ID SEAT=deposit AMOUNT=1000
make mainnet-seat MAINNET_PROGRAM_ID=$ID SEAT=show
```

The k3s deploy does not wait for the maker, so nothing has to be deployed again after the seat is funded; if the sim does not pick the funded seat up, `make k3s-restart SERVICE=sim` in the infra repository starts it again. The market is reduce-only until step 14, so the maker's quotes are refused until then: read `make k3s-logs SERVICE=sim`, and `make k3s-stop-maker` there if it does anything but wait.

## 12. The access lists

The market starts open to every seat. For an invite-only launch, list who may make and who may take, then switch the lists on over the empty book. The market is still reduce-only, so no order is resting.

```sh
make mainnet-access MAINNET_PROGRAM_ID=$ID ACCESS=seat SEAT_OWNER=<maker address> MAKER_MARKETS=0 TAKER_MARKETS=none BLOCKED=no
make mainnet-access MAINNET_PROGRAM_ID=$ID ACCESS=market MARKET=0 MAKERS=on TAKERS=on
make mainnet-access MAINNET_PROGRAM_ID=$ID ACCESS=show
```

For each invited trader whose view is already open, with the owner key from the gate's records (listing an owner who holds no seat takes one for them, and a listed seat is pinned: no sweep ever gives it back):

```sh
make mainnet-access MAINNET_PROGRAM_ID=$ID ACCESS=seat SEAT_OWNER=<owner key> MAKER_MARKETS=none TAKER_MARKETS=0 BLOCKED=no
```

Each call is simulated first, and sends nothing if it would fail (for example for an owner with no view). A seat's lists are sealed: they are never read back, so keep your own record of who you listed.

What this means for an invited user: with the maker list on, an order that could rest (a limit or post-only order that is not reduce-only) is refused for anyone but the maker (`MakerNotListed`). Invited users trade with market or immediate-or-cancel orders, and reduce-only orders of any kind. The liquidation keeper needs no listing.

Do not list an owner who may never trade: listing takes a seat for them, and a view that has held a seat cannot be closed as unused. The lists are set by the admin key only: after step 15, by whoever holds it, and on the next layout with `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=market-access` and `ACTION=seat-access`, since `make mainnet-access` refuses there and names them.

## 13. Move the upgrade authority to the multisig

First confirm, in the multisig's own app, its signers, its threshold and its time lock, and copy the address of its vault, the address that signs for it. Nothing on chain proves a threshold, so this is the one place it is checked. Then:

```sh
make mainnet-upgrade-authority MAINNET_PROGRAM_ID=$ID MULTISIG=<vault address>
```

It refuses an address on the curve (a multisig's vault never is; such an address is a signer's key or a typo; `MULTISIG_IS_A_KEY=yes` overrides, only if a plain key is truly meant) and prints the address on a line of its own to compare, character by character, with the multisig's app through a second channel. It sends nothing. It prints the exact `solana program set-upgrade-authority` command, signed by the admin key, for you to run as printed (it uses the public RPC, so no key is in it). Run it, then run the make target again:

```sh
make mainnet-upgrade-authority MAINNET_PROGRAM_ID=$ID MULTISIG=<vault address>
```

Expect it to say the authority is the multisig's vault. Stop if it does not. Then `make mainnet-status MAINNET_PROGRAM_ID=$ID` shows the upgrade authority too.

**Without a multisig: a dedicated upgrade key.** If there is no time for a multisig at launch, the upgrade authority can be a dedicated hot key, different from the admin (at this step the admin is still the disk key `.keys/mainnet-admin.json`; the hardware wallet takes the role at the handover). Generate it on a machine that is not the server (`solana-keygen new --no-bip39-passphrase --outfile <path>`), keep it only encrypted and offline (an encrypted disk image or USB, never on the server or in the infra secrets), and fund it with just enough SOL for upgrade fees. Hand over with the same target and the explicit override. The on-curve check catches only a vault or program address pasted by mistake; it never catches a typo of a key, since a mistyped key is still on the curve. What catches a typo here is the printed command: with the override it drops `--skip-new-upgrade-authority-signer-check` and names the new key's file as `--new-upgrade-authority`, so `solana` makes that key co-sign and the authority becomes the key you hold, never an address you retyped. Replace the placeholder in the printed command with the real path of the key file, and check the target's last line afterwards says the authority is the address you meant:

```sh
make mainnet-upgrade-authority MAINNET_PROGRAM_ID=$ID MULTISIG=<the upgrade key's public address> MULTISIG_IS_A_KEY=yes
```

Run the printed command, then run the target again until it says the authority is that key. The resume check only requires the admin and the upgrade authority to differ. Whoever holds this key can replace the program and take everything, so the market stays as small as the team could make good. Moving to a multisig later is one command (`solana program set-upgrade-authority`, signed by this key) and is the first thing to do once there is time; with this key, "Shipping an upgrade or a hotfix" below has a variant that signs with it directly (steps 7 and 8), with no time lock.

No signer ever signs a transaction ahead of time against a durable nonce: such a transaction never expires. Every multisig transaction is built, checked from its decoded instructions and signed when it is to be sent.

## 14. Resume the market

The resume run signs as the admin, so it runs now, while the admin key on this machine is still the admin and the admin is no longer the upgrade authority. It is the last step the disk key takes for setup; step 15's `propose-admin` is signed with it too.

First look without opening anything:

```sh
make mainnet-setup MAINNET_PROGRAM_ID=$ID INSURANCE_USDC=500 KEEPER_DEPOSIT=200
```

It prints the mark beside the median of Coinbase's and Bitstamp's SOL/USD prices (Kraken's carries no time, so it is not counted) and what insurance covers at that mark, with the `CAVEAT` line of step 8 (the cover is sized from the insurance funded here), and one line `A resume would be refused now: ...` if the mark is older than the market's max price age, the USDC guard is not passing, the market is not healthy, a shortfall is recorded, the two prices differ by more than 1%, or the open interest cap is not covered at the live mark. If it is not covered, that line names the cap to lower to; lower it, and the position cap with it (`make mainnet-update-market MAINNET_PROGRAM_ID=$ID OPEN_INTEREST_CAP=<lots> POSITION_CAP=<lots> APPLY=yes`; without `APPLY=yes` it only shows the change), then run the line above again.


Before you give the yes, check each of these yourself:

- The keeper is running and its seat is funded (the resume run checks both), and the maker service is up (`make k3s-status` in the infra repository).
- The upgrade authority is the multisig, with the threshold you confirmed.
- The maker is funded and listed, the lists are on (step 12), and the soak numbers are written down.
- The crank's log is clean.

Then:

```sh
make mainnet-setup MAINNET_PROGRAM_ID=$ID INSURANCE_USDC=500 KEEPER_DEPOSIT=200 KEEPER_EVERY=1 RESUME_MARKET=yes
```

On the hosted rollup the custody balance cannot be read: it does not serve the custody token account, and the delegated custody's copy on Solana is stale. Nothing is read as zero. The resume run refuses, saying so, until you give it the insurance the exchange holds: add `INSURANCE_HELD=<whole USDC>` to the line above, the figure "Checking the mark before a resume" says how to take. The cover is then sized from the lesser of the insurance funded and that figure, and the run prints a caveat that custody could not be read.

`KEEPER_EVERY` must match the keeper's, because the run watches the keeper's view for a write for as long as the keeper can go between two (its pause, plus a minute of backoff, plus 30 seconds). Expect `SOL-PERP resumed at a mark of <price>.` If the run is refused for any reason (a stale mark, the guard, a shortfall, the cover, the keeper, its collateral) it exits non-zero with the reason and nothing was opened: fix what it names. The keeper's collateral must also be at least what one takeover of a seat at the position cap needs at the initial margin at the live mark (position cap in lots times the mark times `im_bps`, over 10,000; 111 USDC at a mark of 150 and the launch's caps, 222 USDC at 300), since the keeper's whole job is that takeover; deposit more (`KEEPER_DEPOSIT` raised, or step "Topping up the keeper's seat") if it is under.

## 15. Hand the admin role to the hardware wallet

```sh
make mainnet-propose-admin MAINNET_PROGRAM_ID=$ID NEW_ADMIN=<hardware wallet address>
```

It refuses a key that cannot sign (a multisig's vault), the current admin and the upgrade authority. Then, as it prints:

1. Check the address with the person who holds the wallet, through a second channel, not this terminal.
2. The nominee signs `accept_admin` itself, checking the decoded instruction on the device before signing. No target of this repository signs with a hardware wallet: the admin web app that did is retired, so this needs a signing path of its own, rehearsed first.
3. Run `make mainnet-status MAINNET_PROGRAM_ID=$ID`. The admin must be the hardware wallet's address and no admin pending.

From then on the admin key on this machine cannot send as admin. Every admin target signs with `.keys/mainnet-admin.json` (`mainnet-propose-admin`, `mainnet-update-market`, `mainnet-access`, `mainnet-pause`, `mainnet-market-status`, `mainnet-next-layout` and `mainnet-next-admin`) and stops with a message saying it is not the admin, and the exchange would refuse the admin sends of `mainnet-setup`. So until a hardware wallet can sign what these targets build, keep the admin role on the disk key of step 3, held offline between uses, and skip this step; hand it over only with that signing path rehearsed on the devnet rehearsal, pause, reduce-only and accepting an admin included, and note any blind-signing setting the device needs.

## 16. Open to the invited

Only now point the terminal at the market and let the gate open views. The gate opens views only after its own check of who is asking, with a limit per person, and declines places it does not serve (the United States and Ontario among them). The exchange opens at most 5 new views a day. A view holds no seat: the trader's first collateral deposit takes one.

For each new trader: take the owner key from the gate's records, list it as in step 12 (taker list for market 0), which takes the seat if the trader has not deposited yet, and keep a record. The keeper needs nothing when the invited list grows: it sweeps the exchange's whole seat capacity. Watch the table instead (see "Watching the seat table").

The first hour, keep these open and look at them every few minutes:

- `make k3s-status` in the infra repository: every pod running and ready, no restarts.
- `make mainnet-status MAINNET_PROGRAM_ID=$ID`: SOL-PERP `status 0` (active; 1 is paused, 2 reduce-only), shortfall 0, the price a few seconds old, the USDC guard passing, seats opened as you expect, custody matching what you expect (the `token 0` line ends with the custody balance held, or `not readable here` on the hosted rollup, where nothing here reads it).
- The crank and keeper logs: any `ALERT` line says what to do.
- Your ntfy topic.

## Day to day

### Pausing: who and how

There are three levers, from gentlest to hardest. Pull the gentlest that stops the problem.

| Level | What it does                                                                     | Who                                               | How                                                                                                  |
| ----- | -------------------------------------------------------------------------------- | ------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| 1     | Stops the house maker: cancels every quote and quotes nothing                    | the operator, from the infra repository           | `make k3s-stop-maker` there is the full stop: it cancels every quote and quotes nothing. `MODE=reduce` is the soft stop: it also pulls every quote and places none, and only a flatten trades the maker's own position down, so it leaves no side for users to close against. `MODE=resume` starts it again. If it fails: `make k3s-remove SERVICE=sim` (deletes the Deployment until the next `make k3s-deploy`) |
| 2     | Puts SOL-PERP in reduce-only status: no new risk, withdrawals go on; exits stop once the maker's resting quotes expire (about 20 s), until the admin resumes | whoever holds the admin key           | `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=reduce-only APPLY=yes`. Resume with `STATUS=active` in place of `reduce-only`: it refuses unless the mark check says a resume is safe |
| 3     | Pauses the exchange or the market: no orders, closing orders included            | the same                                          | `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=yes APPLY=yes` for the exchange (`PAUSED=no` unpauses it), or `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=paused APPLY=yes` for the market. The last resort; read `RULES.md` section 3 (check 1) and section 9 first  |

Each of these shows the change and sends nothing until `APPLY=yes` is on the line, so in an incident put it there from the start. They check, as every `mainnet-*` target does, that the program on mainnet is your build, and they sign with `.keys/mainnet-admin.json`. `STATUS=active` is the resume: it prints the mark check's lines, and if the verdict is no it stops with the reason, in the dry run as well, so run it without `APPLY=yes` first and send it only when it says a resume is safe. Add the keeper's `KEEPER_EVERY` (and `INSURANCE_HELD`, where the hosted rollup needs it) to the line as for `make mainnet-markcheck`, since the check it runs is that one. Unpausing the exchange (`PAUSED=no`) runs the same check and stops on a no in the same way, so give it the same `KEEPER_EVERY` and `INSURANCE_HELD`; the keeper must be running for it to pass. When this checkout is not the build mainnet runs (before an upgrade), a pause or a restriction takes `RUNNING_BUILD=<the program file mainnet runs>` and is compared with that file instead; an unpause or a resume refuses it, since they run on this build only. Before step 14 the market is reduce-only already, which is the pause you have.

On the next layout, level 2 and the market's level 3 go through the admin command, since `make mainnet-market-status`, `make mainnet-update-market` and `make mainnet-access` refuse there and name the action to use: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=market-status MARKET=<id> STATUS=reduce-only APPLY=yes` (or `STATUS=paused`), and the resume `STATUS=active`, which runs the mark check's own checks on the market and refuses unless every one passes: the market has its heap and extension; the outside price is the median of the market's own public sources (`referenceSources`, `sdk/src/operator/prices.ts`: three exchanges' USD pairs for a crypto market, three quote services for a stock, the S&P token's exchanges and its fund's quotes, two spot feeds and a quote service for a metal), fetched now, a price its source stamps more than 120 s old dropped, and the mark is within 100 bp of it; the mark is fresh and its health healthy; the USDC guard passes; no perp market records a shortfall; insurance covers the open interest cap at this mark (by the sizing settings once bit 10 is set); the admin is not the upgrade authority; and the keeper is funded and seen running. Give it the keeper's `KEEPER_EVERY` (and `INSURANCE_HELD` where the hosted rollup needs it) as for `make mainnet-markcheck`. When fewer than two of the market's sources answer with a fresh price (a stock's sources outside its session, whose last trade is stale, or sources that cannot be read), the resume refuses and says so; only then is the price typed, and only as an override: `REFERENCE=<the price in USD of one whole base token on a public exchange, now> REFERENCE_OVERRIDE=yes`, which the command prints on an `OVERRIDE` line before anything else and checks exactly as it checks a fetched one. `REFERENCE` without `REFERENCE_OVERRIDE=yes` is refused. The exchange's pause stays `make mainnet-pause`, whose unpause on the next layout also refuses while no house seat has a shared budget. "The admin command's actions", under the move below, lists every other lever there: insurance, caps, access lists, the custody cap, the house maker's budget, pool pages and heaps.

Level 2 is not a way to keep users exiting. A reduce-only order never rests, so a user can close only against quotes already resting, and the maker's expire within its quote life (the 10 s requote interval plus a 10 s margin, so about 20 s), and it places none while the market is reduce-only. Once those expire, exits stop until the admin resumes the market. Resuming quickly is the exit.

Decide before launch who else can reach level 2: only whoever holds the admin key can. If that is one person, say so in your own plan and keep a second copy of the key somewhere that person can get to.

### Raising caps in steps

- The open interest cap and the position cap: the market is sized so that insurance covers the open interest cap at the live mark (`RULES.md` section 12): `open_interest_cap <= insurance / (mark * (gap - penalty))`, with a 20% gap and a 2% penalty. Raise insurance first, then the caps (`make mainnet-update-market`; on the next layout `make mainnet-next-admin ACTION=fund-insurance` and `ACTION=update-market`, which refuses a cap more than doubled unless `OVERRIDE=yes`). The current layout has no target that funds insurance after setup: `make mainnet-setup` funds it once. It only lowers a cap or raises it back to the launch's own figures, and only while insurance covers it, sized as the mark check sizes it (funded insurance, lowered by public custody and by `INSURANCE_HELD`); on the hosted rollup a raise needs `INSURANCE_HELD=<whole USDC>` and is refused without it, while a lowering never needs it. That is deliberate.
- Re-check what insurance covers whenever it falls or the mark moves far from where the caps were sized. The tooling computes it from the USDC the launch funded, lowered where public custody shows less beyond the keeper's seat; it cannot see a deficit insurance paid, because the insurance seat is sealed. After an incident that paid deficits, give the checks `INSURANCE_HELD=<whole USDC>`, taken as "Checking the mark before a resume" says, (on `make mainnet-markcheck` and on a resume run of `make mainnet-setup`). It can only lower the figure the cover is sized from, never raise it, and a figure at or above what the tooling already bounds changes nothing.
- `max_seats_per_day` (it counts views opened): raise it (`update_exchange`) only as the invited list grows. No target here sends `update_exchange` but `make mainnet-setup`, at its own figure, while the admin key on this machine is the admin.
- Loosening a limit needs a week of measured data. Tightening can happen at any time.

### Watching the seat table

On the next layout the table cannot grow: the keeper's release sweep (`release_empty_seats_v4`) gives back seats emptied by a liquidation or a cover, a withdrawal that empties a seat releases it itself, and the gate's daily figure is the lever. On the current layout the table starts at 2,048 seats and is grown in place with `extend_ledger`, which no target here sends (33 seats a call, batched into transactions, 9,728 lamports of rent a seat). Grow it ahead of need, as the table fills, up to 34,492, the most an account holds (`extend_ledger` refuses past it with `LedgerTooLarge`). The move to the next layout takes a ledger of any of these sizes, but the next layout cannot grow the ledger, so grow it before the move to what the next layout will need ("Moving the exchange to the next layout" below; the move's rent grows with the seats). No further upgrade is needed: `reconcile_shortfall` reads the table a range at a time (`RECONCILE_SEATS_PER_CALL` seats a call), and the keeper sends as many calls as the table needs. The keeper's pass time grows with the table, about 3.3 s per 1,000 seats per perp market as measured, so a table of 34,492 seats takes about 112 s a pass on one market. Unless `KEEPER_DEADLINE` is set, the keeper scales its pass deadline with the seat capacity and the number of perp markets; after growing the table, watch for its log line that a pass took more than half of its deadline, and give it more time or run more keepers over parts of the table before it fails passes. From 8,192 to 12,288 adds about 39.8 million lamports of rent (0.04 SOL), paid by the exchange, so keep its float above the alert; top it up with `make mainnet-float-topup MAINNET_PROGRAM_ID=$ID KEYFILE=<a funded wallet's key file> AMOUNT=<SOL, 5 at the most>`.

Nobody can read the sealed ledger, so gauge occupancy from the views the gate has opened less those closed (the gate exposes the count): every seat has a view, so that is an upper bound. Alert at 70% of `seat_capacity`; then grow the table, lower the gate's rate, or raise `min_seat_deposit` (`update_exchange`). A full table refuses only a deposit that would take a seat (`SeatTableFull`); existing traders are not affected. The keeper's release sweep (`RELEASE_EVERY_MS`, ten minutes by default, in ranges of `RELEASE_RANGE` seats) gives back seats that are empty and unpinned. While the taker list is on, every invited trader is pinned and never recycles, so switch it off at the public opening.

### Checking the mark before a resume

`INSURANCE_HELD` is the insurance seat's balance in whole USDC. The seat is sealed, and no target of this repository reads it on the hosted rollup. Take the insurance funded (what setup funded, as the deployment description records it, plus every `ACTION=fund-insurance` since) less every shortfall the keeper's log says it covered since (`records a shortfall of ...: covering every seat`); when in doubt give a lower figure, which can only make the check stricter.

Every resume, at launch or after an incident, rests on the same check. Before step 15 it is part of `make mainnet-setup` (step 14 and the `RESTORE=resume` runs). After an incident the resume is `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=active APPLY=yes`, which runs this same check and refuses unless it says a resume is safe; the check also has a target of its own that needs no admin key:

```sh
make mainnet-markcheck MAINNET_PROGRAM_ID=$ID KEEPER_EVERY=1
```

It reads and prints: the market's status, the mark with its age against the market's max price age (a mark older than it is `TOO OLD` and a resume is not safe), the USDC guard's state, the market's price health and every recorded shortfall (any of them not clean is a no), the median of Coinbase's and Bitstamp's prices (Kraken's carries no time, so it is not counted), the gap between them, what insurance covers at that mark against the open interest cap, who the upgrade authority is, and the keeper's seat, recorded deposit and liveness (it watches the keeper's view for a write, for as long as a running keeper can go between two, so give it the keeper's `KEEPER_EVERY`; the keeper's key file `mainnet-keeper.json` must be in `.keys` on this machine, or it says the keeper cannot be confirmed). On the hosted rollup it cannot read the custody balance (the rollup does not serve the custody token account), so unless you give it `INSURANCE_HELD=<whole USDC>`, its last line says a resume is not safe, and says why; run it again with the figure (`make mainnet-markcheck MAINNET_PROGRAM_ID=$ID KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC>`). With the figure it sizes the cover from the lesser of the insurance funded and that figure, and prints a caveat that custody could not be read. A keeper funded before the deployment kept deposit records shows "no deposit record" and the collateral its view holds; that collateral counts as funded. Its last line says plainly whether a resume is safe by what it read. It sends nothing and refuses nothing: the answer is yours to act on. Resume only after it says a resume is safe, and run it again just before you send, since the exchanges move (the resume target repeats it itself and refuses on a no).

### Topping up the keeper's seat

Every takeover that loses money shrinks the keeper's collateral for good. When the keeper's log prints `ALERT ... the keeper's margin cannot carry its position`, or the mark check shows its collateral low, deposit more:

```sh
make mainnet-keeper-deposit MAINNET_PROGRAM_ID=$ID KEYFILE=<a funded wallet's key file> AMOUNT=<whole USDC>
```

The wallet is any one that holds the USDC on Solana (with a little SOL for the move): not the admin's, so this works after step 15, and not the keeper's. It moves the USDC into the rollup and deposits it as collateral to the keeper's seat; nothing here can take anything out of the seat. The keeper's address is the one of `.keys/mainnet-keeper.json`, or of the key file `KEEPER_KEYFILE=<file>` names (a further keeper's, step 15 of the move to the next layout), or `KEEPER=<its public key>` (`solana-keygen pubkey` on the server's key file) where that file is not on this machine; when both a key file and `KEEPER` are there they must be the same key. There is no cap to raise: the only ceiling on a deposit is the fixed technical one of RULES 11, far above any real balance. The keeper shows the new collateral after its next sweep, and takes the seat that raised the alert on the first sweep its margin can carry. Where `.keys/mainnet-deployment.json` records the keeper's deposit, the command adds the amount to it. Do not run it while a setup run is going.

After this command the recorded total exceeds the `KEEPER_DEPOSIT` of your earlier setup lines, and a later `make mainnet-setup` refuses a lower figure: pass the new total as `KEEPER_DEPOSIT` (the old figure plus what you added, in whole USDC) on every later setup run.

Before step 15 you can do the same with `KEEPER_DEPOSIT` raised on `make mainnet-setup`, which deposits the difference from the admin's own USDC. Use one way for one top-up, never both.

### A position the keeper cannot close

A position the keeper holds that is under the market's minimum order size or notional prints a `market N: ALERT, the keeper holds ... lots` line on every sweep and holds back the healthy ping while it stands. Its exposure is small (under one minimum order) but real, and nothing closes it automatically. Routes, in order:

1. Wait for a takeover on the other side: the keeper takes seats blind, and a takeover that offsets the position clears the alert on the next sweep.
2. Offset it by hand. There is no one-command tool for this. With the keeper stopped (`make k3s-remove SERVICE=keeper` in the infra repository, so nothing else rotates its order keys; it deletes the Deployment, and `make k3s-deploy` creates it again), the market active, and the keeper's seat listed as a taker for market 0 if the taker list is on (`make mainnet-access ... ACCESS=seat SEAT_OWNER=<keeper> TAKER_MARKETS=0 ...`), use the SDK's `TraderClient` with `.keys/mainnet-keeper.json` (as `signedIn` in `ops/keeper.ts` does) to send a market order on the opposite side of size `position + minimum order size`, so the seat ends on the other side with at least the minimum, then a reduce-only market order for what is left, which closes it. Start the keeper again with `make k3s-deploy` and check the alert is gone. A market in reduce-only status or paused takes only reduce-only orders, which cannot do this.
3. If neither is possible, tell the invited users, keep the maker off the side that would grow it, and keep the alert standing: do not silence it.

A keeper that cannot save its order key checkpoint (the keeper-state folder is not writable) fails its sweeps, prints `ALERT: could not save the order key checkpoint ...` with how far the keys' index is from the 100,000 a restart's search gives up at (reused keys keep the index near 100 for a keeper that rotates once a second), and exits after `KEEPER_GIVE_UP` failed sweeps: make the folder writable at once.

The keeper keeps no seat count. Each sweep it reads the exchange's seat capacity and sweeps every seat below it, so a table that grows is covered from the next sweep (the log says by how much it grew), and there is no value to set, lose or re-derive. Beside the sweep, and never holding it up, it sends `release_empty_seats` over the table every `RELEASE_EVERY_MS` in ranges of `RELEASE_RANGE` seats. Anyone may send that instruction, so a keeper that is down delays the recycling of empty seats and nothing else.

### Exiting a seat, and a response that was lost

`make mainnet-exit` and `make mainnet-round-trip` write each send down in `.keys/mainnet-exit-<owner>.json` before it is broadcast (the amount, the seat withdrawal, and the signature of each Solana transaction, derived from the signed bytes). Run again after any failure with the same `KEYFILE`, `AMOUNT` and `METHOD`: the run checks the record against the rollup balance and Solana before it builds anything, never withdraws from the seat twice for one exit, and carries on from what landed. A transaction that may still land makes it wait (until the block height it names has passed); a seat withdrawal whose outcome cannot be shown asks for `EXIT_SENT=landed:<id>` or `lost:<id>` after you have looked. A Solana send that any run saw as `processed` is marked so in the record and is never dropped on a later missing status, even after its blockhash has expired, because a node that lags can answer nothing for a transaction another node executed. It waits until it is confirmed or you answer `EXIT_SENT=landed:<signature>`, which needs the signature shown as confirmed or finalized on an explorer, or the owner's token account on Solana already holding the amount. There is no `lost` answer for it: only if the finalized chain has no trace of the signature and the owner's balances on both sides are unchanged, delete the record file by hand and run again. A different amount is refused while an unfinished exit is recorded. The round trip needs about 0.03 SOL in the owner's account (the move in and the exit), the exit itself about 0.01.

### Keys

- The gate key leaks: lower the seats a day (`update_exchange`), then rotate the gate with `update_exchange` and replace the key in the gate service. A stolen gate key can open seats, up to the day's limit, and nothing else.
- The admin key or its device is in doubt: `propose_admin` from it to the second device's address, `accept_admin` signed by the second device (step 15 says what that needs), checked through a second channel. Do it at once.
- Never replace the maker seed once the maker holds money: it is the seat. Flatten, withdraw inside the rollup, exit with `make mainnet-exit`, then switch.

## Incident checklist

Start every incident the same way: stop the maker (level 1), look, then decide. Write down the time and what you saw as you go.

| What you see                                                                | First action                                                                                                       | Then                                                                                                                                                     |
| --------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| The crank prints `ALERT` or a market is dislocated, settling or `stale`     | Level 2 (reduce-only) with `make mainnet-market-status` (above) if the log says to                                 | `make k3s-logs SERVICE=crank`; check the private RPC (replace `.keys/mainnet-rpc-url`'s address in the infra secrets, run `make k3s-deploy`, which restarts the crank on the new address); resume with `STATUS=active` only after `make mainnet-markcheck` says a resume is safe |
| The USDC guard is not passing (`make mainnet-status` says `NOT passing`, or the mark check says so)    | Level 2                                                                                                            | The guard fails closed: orders that add risk are refused. Wait for it to pass again; resume with `STATUS=active` after `make mainnet-markcheck` says a resume is safe |
| A market shows a shortfall above 0                                          | Level 2                                                                                                            | Collateral withdrawals are refused for everyone until it is covered (`RULES.md` section 12a). Tell the users, fund insurance (`make mainnet-next-admin ACTION=fund-insurance` on the next layout), follow section 12a |
| The keeper is down or its sweeps end `stale price`                          | `make k3s-logs SERVICE=keeper`, `make k3s-restart SERVICE=keeper`                                                          | Nobody is liquidating while it is down. If it does not come back within minutes, Level 2. An `ALERT` about its own margin says to fund its seat: `make mainnet-keeper-deposit` (below), from any funded wallet |
| The keeper holds a position it could not close (`ALERT`)                    | Watch it: it is retried every sweep                                                                                | If it lasts, close it from the keeper's seat by hand, or get orders onto that side of the book (the maker quoting it helps)                                |
| The keeper prints `ALERT market N is wound down, but its range settlement passed over ...` | Nothing to pause: every other seat of the market is settled, and the keeper sends each seat named `settle_wound_down_v4` once every sweep | The market stays settling and its withdrawals stay held until each named seat settles. The keeper logs the refusal each seat's settlement alone gives (`seat S stays passed over: ... refused with <name>`), and its health file's `settlePassedOver` gives how many and the first eight. The program refuses a seat there only for its own numbers, which no seat should reach: follow "You suspect a bug" below. `RECOVERED market N` says the last is settled |
| A bot prints `ALERT <bot>: ... rollup ...` (its fee payer's balance on the rollup fell) | Top up that bot's key on the rollup so it does not run dry | The bots skip preflight on the rollup and send every round, sound only while the rollup charges nothing. Read `rollupFees` in the bot's health file (`lamports`, `spentLamports`, `spentLastHourLamports`) and ask the rollup's operator what it charges. A fall across rounds that sent only calls meant to be free alerts whatever the setting, and means the bots' sending must change. Spend from paid sends (the inbox crediting bot's refunds on Solana, if the rollup's copy of its key shows their fee) alerts past `ROLLUP_SPEND_ALERT_PER_HOUR`, lamports an hour, set for every bot (unset, any spend). `RECOVERED <bot>` when neither holds; either holds back the ping |
| Market data, the gate or the maker misbehave                                | Level 1                                                                                                            | `make k3s-logs SERVICE=sim`; `MODE=reduce` pulls the quotes and leaves nothing for users to close against                                                                                             |
| The rollup or its endpoint is down                                          | Do not change anything. Tell the users                                                                             | The crank and keeper back off and keep trying. Funds sit in the rollup: nothing in this repository can move them without it                               |
| The gate key is stolen or views open that you did not expect                | Lower the views a day to 0 (`update_exchange`)                                                                     | Rotate the gate (above); list nobody new until it is replaced                                                                                              |
| The admin key or its device is in doubt                                     | Level 1, then hand the role over (above)                                                                           | Do not sign anything on the device in doubt except the `propose_admin`                                                                                    |
| The upgrade authority's multisig is in doubt (a signer's device)            | Level 2                                                                                                            | Change the signers in the multisig's app. Until the program is final, the multisig is what can replace it                                                  |
| You suspect a bug                                                           | Level 2, then level 3                                                                                              | Do not guess: a program that cannot be explained is not resumed. Reproduce on the rehearsal (devnet) with the same build before anything is changed         |

Afterwards: `make mainnet-status MAINNET_PROGRAM_ID=$ID` (on the next layout, `make mainnet-markcheck` too, which also shows the cover), the logs of the crank and keeper, and the bots' health files, all agree and are clean; resume only after `make mainnet-markcheck` says a resume is safe; note what happened, what you did and what you changed.

## Shipping an upgrade or a hotfix

An upgrade replaces the program, so it goes through whatever holds the upgrade authority and nothing shorter: the multisig, or the dedicated upgrade key if that is the path taken (steps 7 and 8 differ; the rest is the same). The program on mainnet must stay byte for byte the build every bot is given (the crank, the keepers, the session bot and the inbox crediting bot each check it before their first round), so their file changes with it.

1. Level 2 (reduce-only) first: `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=reduce-only APPLY=yes` (add `RUNNING_BUILD=<the program file mainnet runs now>` when this checkout is not that build). On the next layout that target refuses; send `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=market-status MARKET=<id> STATUS=reduce-only APPLY=yes` for each market from the checkout of the build mainnet runs, before step 2 moves it, since the admin command takes no `RUNNING_BUILD`. With a multisig, a hotfix waits for its time lock like any upgrade, and the market stays reduce-only meanwhile. With the upgrade key there is no time lock: the upgrade lands as soon as you send it, so the market is reduce-only only for as long as you take, and a stolen key upgrades just as fast.
2. First save the build mainnet runs now, the way back, before the new build overwrites `target/mainnet/$ID/noirwire_orderbook.so`:

   ```sh
   mkdir -p .keys/previous
   cp target/mainnet/$ID/noirwire_orderbook.so .keys/previous/noirwire_orderbook.so
   shasum -a 256 .keys/previous/noirwire_orderbook.so
   make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=yes RUNNING_BUILD=$PWD/.keys/previous/noirwire_orderbook.so
   ```

   Write the sha256 down with the deployed commit; it must be the one recorded when that build was deployed. The last line has no `APPLY=yes`, so it sends nothing, and it compares the file with the program on mainnet byte for byte first: it must not say the deployed program is not the build (on a paused exchange it then stops with `already paused`, which is fine). If the file is gone or differs, make it again with `make check-mainnet DECLARED_ID=$ID` on a checkout of the deployed commit and repeat.

   Then build at the tagged commit: `git checkout --detach <commit>`, a clean tree, then `make check`, `make unit`, `make test-audit`, and `make check-mainnet DECLARED_ID=$ID`. Record the sha256 of `target/mainnet/$ID/noirwire_orderbook.so`, and compare it with a build on a second machine.
3. Prove it reads the state the deployed build left. `make test-upgrade UPGRADE_FROM=<the deployed commit's target/deploy/noirwire_orderbook.so, from make build at that commit>` covers only an upgrade from an `NWX2` build (the trigger release below): it expects the layout not active after the deploy, so it does not pass from a build that already runs `NWX3`. For the next layout's release no target upgrades the deployed binary in place: `make test-migration`, `make rehearse-migration` (`docs/REHEARSAL.md`) and the soak (`docs/SOAK.md`) all start on the new build. So do the binary upgrade and the way back once by hand on the devnet rehearsal: deploy the deployed commit's `check-mainnet` build for the rehearsal's id, set up and trade on it, upgrade to the new build as in steps 5 to 8, check the seats, orders and a withdrawal, then deploy the saved build again and check the same. An upgrade that changes what the bytes of live accounts mean is not applied by deploying alone: the exchange's layout (`Exchange.layout`) is checked by every instruction, and the new build moves an exchange from the old layout to the new only through its migration instructions, under a pause (see the trigger release below). A test must run the whole runbook order from the deployed build, including the abort.
4. Check the room. The next layout's build is about three times the size of the launch build (`docs/SOAK.md`, "What it costs"), so read its rent for yourself. An upgrade whose build is larger than the program account needs the account extended first, or the deploy fails: `solana -C .keys/mainnet-solana-cli.yml program show $ID` prints the account's `Data Length`, to compare with `wc -c < target/mainnet/$ID/noirwire_orderbook.so`; when the build is larger, run `solana -C .keys/mainnet-solana-cli.yml program extend $ID <bytes> --keypair <the upgrade key file>`, with at least the difference and some headroom: the upgrade key signs and pays, and with a multisig the extend goes through it like the upgrade. The signer pays the rent of the added bytes.
5. Step 6 deleted the deployer key, so make a fresh deployer key and a fresh buffer key, point the CLI settings at the new deployer, and fund the deployer as in step 4 (the new build's rent from `solana rent`, plus 1 SOL; the rent comes back to its address when the multisig's upgrade spills the buffer). Then write the new program to a buffer:

   ```sh
   solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-deployer.json
   (umask 077; printf 'json_rpc_url: "%s"\nwebsocket_url: ""\nkeypair_path: ".keys/mainnet-deployer.json"\ncommitment: confirmed\n' "$(cat .keys/mainnet-rpc-url)" > .keys/mainnet-solana-cli.yml)
   solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-buffer.json
   solana -C .keys/mainnet-solana-cli.yml program write-buffer target/mainnet/$ID/noirwire_orderbook.so \
     --keypair .keys/mainnet-deployer.json --buffer .keys/mainnet-buffer.json \
     --max-sign-attempts 100 --with-compute-unit-price 10000
   ```

6. Check the buffer holds the build: `solana -C .keys/mainnet-solana-cli.yml program dump <buffer address> buffer.so`, then `shasum -a 256 buffer.so target/mainnet/$ID/noirwire_orderbook.so`. The two must match. Delete `buffer.so`.
7. With the upgrade key instead of a multisig: hand the buffer to that key with `solana -C .keys/mainnet-solana-cli.yml program set-buffer-authority <buffer address> --new-buffer-authority <the upgrade key's address> --keypair .keys/mainnet-deployer.json`, then go to step 8's variant. With a multisig: hand the buffer to the multisig: `solana -C .keys/mainnet-solana-cli.yml program set-buffer-authority <buffer address> --new-buffer-authority <vault address> --keypair .keys/mainnet-deployer.json`.
8. In the multisig's app, build the upgrade of `$ID` from that buffer, with the deployer's address as the spill. Every signer checks the decoded instruction, the program id, the buffer and its sha256 before signing. The time lock runs. With the upgrade key, deploy from the buffer yourself, signed by it, on the machine that holds the key: `solana -C .keys/mainnet-solana-cli.yml program deploy --program-id $ID --buffer <buffer address> --upgrade-authority <upgrade key file> --keypair .keys/mainnet-deployer.json` (the spill goes to the deployer's address), then go straight to step 9, and to the reduce-only checks of steps 10 and 11.
9. When the upgrade lands, put the new build where the crank and keeper read it and update them at once: in the infra repository, point it at the new program file and the new commit, then `make k3s-deploy` (it waits for every pod to be ready, not for the maker). The crank and keeper exit while the program on mainnet is not their build, and they will until this is done.
10. Check: `make mainnet-status MAINNET_PROGRAM_ID=$ID` says `program bytes   the build at ...` for the new file (on the next layout its `deploy` line says only a build that runs `NWX4` may be deployed, and the rest of the status follows); the crank is syncing; the keeper is sweeping; `ACCESS=show` shows the lists as they were. How soon the rollup serves an upgraded program is for MagicBlock to say: get their answer before the first upgrade and write it here, and read the market's counters after it (they must not have reset).
11. Run `make mainnet-markcheck MAINNET_PROGRAM_ID=$ID`, and, only if it says a resume is safe, resume with `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=active KEEPER_EVERY=1 APPLY=yes` (add `INSURANCE_HELD=<whole USDC>` to both lines where the hosted rollup needs it; the resume repeats the check and refuses on a no). On the next layout resume each market with `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=market-status MARKET=<id> STATUS=active KEEPER_EVERY=1 APPLY=yes` instead. Delete the buffer key.

### Going back to the previous binary

Whether it is safe depends on where the exchange stands. `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID` without `APPLY=yes` says which: `layout current`, `layout frozen` or `the next layout is active`.

| Exchange | Previous (`NWX3`) binary |
| --- | --- |
| Current layout, new build deployed, never frozen | Safe: the new build changes no account's layout until the freeze. `make test-upgrade-rollback` runs it. |
| Frozen (`NWM4`) | Never. The earlier build knows neither this layout nor the abort. Abort first (step 13 of the move). |
| Current layout again, after an abort | Safe. First, still on the new build, close what the move created (`make mainnet-next-layout MAINNET_PROGRAM_ID=$ID CLOSE=yes APPLY=yes`): the earlier build has no instruction that closes it, so the rent would stay in those accounts. Take profits and stop losses the move dropped stay dropped. |
| Next layout active (after step 12 of the move) | Never. Repair is forward only. |

The two safe rows keep every account intact, but the deployed build reads MagicBlock's price account only at its old length of 134 bytes, and MagicBlock now serves 144. Back on that build, no perp market can update its mark again, which is the trading stop this upgrade fixes. Treat going back as a way to keep funds and state safe while a forward fix is built, not as a way to keep trading. `make test-upgrade-rollback UPGRADE_FROM=<the deployed commit's test-network build>` runs every row on a local network; its markets are priced by the test oracle key, so it does not show the price account limit.

For a later upgrade from one next-layout build to another, also read the conditions under "Before a build that changes where a waiting exit is held" below and under `ACTION=loss-settings` (bits 12 and 15).

1. Restrict the market or pause the exchange (step 1 above, or `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=yes APPLY=yes`).
2. Check the saved file: `shasum -a 256 .keys/previous/noirwire_orderbook.so` prints the sha256 you wrote down at step 2.
3. Deploy it as in steps 5 to 8 above, with `.keys/previous/noirwire_orderbook.so` in place of `target/mainnet/$ID/noirwire_orderbook.so` in the `write-buffer` command and in the sha256 comparison. The program account keeps its extended length, which is harmless: the bytes past the file are zero.
4. In the infra repository, set the pins and the `orderbook-noirwire-k3s` worktree back to the deployed commit, put the saved file at `orderbook_built_program`, and run `make k3s-deploy`.
5. In this repository, check out the deployed commit and copy the saved file to `target/mainnet/$ID/noirwire_orderbook.so`. Run `make mainnet-status MAINNET_PROGRAM_ID=$ID` (`program bytes   the build at ...`). The rollback ends here. Leave the restriction or the pause on, and do not resume or unpause on this binary: it cannot read the price account, so no mark check can pass.
6. To trade again, ship a forward build that reads the price account at 144 bytes, with "Shipping an upgrade or a hotfix". Once it is deployed, run the mark check from its checkout (`make mainnet-markcheck`, under "Checking the mark before a resume"). Only after it says a resume is safe, resume and, if paused, unpause.

**Before a build that changes where a waiting exit is held goes onto a cluster that runs the next layout.** A build that keeps a take profit or stop loss waiting for its order outside the trigger heap (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, 6.6) expects every record the cluster already holds to be in that form. Before the upgrade on each cluster, read the `records` count of each market's published heap on that cluster and require 0: `make mainnet-status MAINNET_PROGRAM_ID=<id> HEAP_RECORDS=yes` (and `rehearsal-status` or `local-status` with the same `HEAP_RECORDS=yes`) prints a line for each perp market and fails unless every published heap reads as empty, a heap it cannot read included. Do not make the upgrade unless the command passes on that cluster. A market with no published heap holds none, and its line says `none published`; a cluster still on the current layout has no heaps and says `none on this layout`. Read it even where bit 2 (`attached_exits`) was never opened: the gate bits do not prove that no record was made. Where records exist, close the bit (`ACTION=features CLOSE=attached_exits`; cancels, fires and reaps still run), let owners cancel and the keeper reap until every count is 0, or reset that cluster's next-layout state, and only then upgrade. If records must survive, on a cluster with real users, the new build reads a record that carries no parent price as riding on an order that still rests, so no protection is lost; converting those records is a separate change.

**Upgrading a cluster on the next layout to a build with the group wait (bit 15).** Bit 15 is closed until the admin opens it, and the upgrade is made with it closed: until then profit waits across the exchange as before. Keep it closed until the steps of "Shipping an upgrade or a hotfix" are done and the new build has run. Some calls change their accounts with that build: `cover_shortfall_v4`, `cover_shortfall_range_v4` and `clear_insurance_spent_v4` name the root record, `settle_wound_down_v4` and `settle_wound_down_range_v4` name Stats4, `vault_claim_v4` names the root record and the sidecar, `set_features_v4` names every perp market's risk page when it opens the group wait, and the signer of `start_wind_down_v4` is named the starter. So the keeper, the admin command and every client are updated at step 9 with the program. Then, in this order: check the rollback condition above, since from the first stamp no earlier build can be deployed; open bits 10, 11 and 12 if any is closed, one a run; wait until no perp market is unsettled and the profit wait after the last one has passed; and run `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=group_wait APPLY=yes`. The program refuses it with `GroupWaitUnsettled` (410) while profit waits across the exchange, and the command checks the same from every perp market's row first. `CLOSE=group_wait` goes back to the exchange-wide wait at once.

**Upgrading from the deployed build to the trigger release (`RULES.md` sections 9, 12c and 12d; `DESIGN.md` section 9).** This applies only to an exchange that still reads `NWX2`; one that reads `NWX3` has done it, and goes on to "Moving the exchange to the next layout". This release gives some bytes of every seat a new meaning (the trigger identity), adds a trigger book for each perp market, renames the instructions whose arguments changed (`set_price_source_v2`, `set_quote_source_v2`, `update_market_v2`, `create_market_v2`), and reads one price per market and one for the USDC guard from MagicBlock's accounts inside the rollup. There is no second price: nothing confirms a liquidation or a funding interval but that account. Account sizes are unchanged. A market and the USDC guard stay bound to what they were bound to until you rebind them, and a market the earlier build ran cannot resume until it has been rebound (step 8). The upgrade is the steps of "Shipping an upgrade or a hotfix" above with the additions below, in this order. For this release the order of the steps below replaces the generic procedure's: the crank and keeper are not redeployed at that procedure's step 9 once the upgrade lands, but at step 9 below, after activation and the rebind. Run the whole order on the rehearsal network first, from the deployed binary, with the gates of "What the rehearsal must show" at the end of this section met.

**The time budget.** From step 1 to step 11 the exchange is paused, which blocks placing orders, funding, liquidation and trigger firing, and does not block deposits, withdrawals or cancels. What users can do depends on the phase. While the earlier build runs (step 1 until the rollup serves the new binary after step 4), deposits, withdrawals and cancels are accepted. On the new build before activation (until step 7), the new build refuses them with `LayoutNotActive`, as it refuses every instruction that needs the active layout. After activation and until the resume (steps 7 to 11), they are accepted again, and placing orders stays blocked by the pause. Whenever withdrawals are accepted, a seat that holds a position cannot withdraw once its market's mark is older than `maxPriceAge` (10 seconds), and the crank is stopped from step 2, so after that interval only seats without a position can withdraw. The window must be short and announced. Before the day, write down how long each step took on the rehearsal (the deploy and the scan dominate), add the margin the rollup's pickup of the new binary needs once MagicBlock has said how long that takes, tell the users the start and the end, and fix the time at which you abort if activation has not happened. Abort is possible only before step 7.

**Two points of no return.** Step 7 (`activate_layout`) and step 8 (the first rebind). Before step 7 you can abandon the upgrade by redeploying the earlier build (as in steps 5 to 8 of "Shipping an upgrade", with the file you saved at its step 2): the new build wrote nothing the earlier one would misread, and the trigger books it created are accounts the earlier build ignores. After step 7 the only way is forward, with a fixed build, and the earlier build must never run on this data again: it reads the seat's epoch and generation bytes as bits of the access masks, its `set_seat_access` and its seat writers zero them, and its trades do not advance generations, so a trigger set under the new build could later match a different position. Trigger books cannot be trusted again after that, and recovery needs a forward build that moves to new book accounts, or proves a full clear, before any trigger is set or fired. Keep a tested forward-fix build and the signer path to deploy it ready before step 7. Each step below ends with a readback; do not go on until it says what the step claims.

1. Announce the window and pause the exchange, and keep it paused until step 11: `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=yes RUNNING_BUILD=<the deployed commit's target/mainnet/$ID/noirwire_orderbook.so, from make build-mainnet at that commit> APPLY=yes`. Reduce-only is not enough: it does not close the liquidation instruction. Pause SOL-PERP itself too: `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=paused RUNNING_BUILD=<the same file> APPLY=yes`. The program on mainnet is still the earlier build here, so both commands compare it with that file, not with this checkout's build; the pause instructions are the same in both. The program rebinds a market's price source only while that market is paused. Leave `APPLY=yes` off either line first to see the change. Readback: `make mainnet-status MAINNET_PROGRAM_ID=$ID` says the exchange is paused and SOL-PERP is `status 1`.
2. Stop the crank, the second crank and the keeper. Mainnet's services run on k3s (the infra repository's `inventory/hosts.yml` lists them in `k3s_services` of box-a, and box-a's Docker `services` list is empty), so the infra repository's Docker stop target does not reach them, and k3s has no stop: in the infra repository run `make k3s-remove SERVICE=crank`, then `SERVICE=crank2`, then `SERVICE=keeper`. That deletes the Deployment and the cluster does not start it again; the key files stay on the node, and step 9's `make k3s-deploy` creates the Deployments again. They would exit by themselves once the program on mainnet is no longer their build; removing them first keeps their last round out of the pre-state. Leave the sim and the other services alone. Readback: `make k3s-status` lists no crank, crank2 or keeper pod (the cluster watcher reports them missing until step 9).
3. Record the pre-state, and keep the output with the release notes: `make mainnet-status MAINNET_PROGRAM_ID=$ID` in full (the layout, which must read `NWX2`, and the `deploy` line, which must say `ready to deploy` and name `NWX2`; the `seats a day` line; each token's line; each market's status, health and shortfall; each price line), `ACCESS=show` for the lists, and the sha256 of the program file the cluster runs now. The hosted rollup does not serve the custody token accounts or the ledger to an outsider, so a token's line reads `sealed, so not shown` or `not readable here` and the ledger reads as sealed: balances and open interest cannot be read here. That the upgrade moves no balance is what `make test-upgrade` proves on the rehearsal network. Step 12 compares against this.
4. Deploy the new program: steps 2 to 8 of "Shipping an upgrade or a hotfix". Run `make test-upgrade` as in its step 3, with `UPGRADE_FROM` the deployed build, since that is the proof the new build reads what the earlier one left and aborts cleanly. Readback: `make mainnet-status` says `program bytes   the build at ...` for the new file and the layout still `NWX2, NOT ACTIVE`; the market's counters have not reset. Do not go on until the rollup serves the new binary (MagicBlock's answer on pickup time, written in step 10 of "Shipping an upgrade or a hotfix"): the dry run of step 5 simulates an instruction that only the new build has, so it fails until it does.
5. **Create and finalise the trigger books.** The earlier build's markets have none, and every order-key instruction of this build names the market's trigger book, so each perp market needs one before trading resumes. Every perp book is created at the size of the largest ledger, whatever the ledger holds, so there is no order to keep between this step and extending the ledger, and the step runs before activation (creating and finalising a book writes only accounts that did not exist). `make mainnet-trigger-books MAINNET_PROGRAM_ID=$ID` is the dry run: it prints each perp market's book as missing, partly grown, full size and not finalised, or ready, and sends nothing. The book is sealed, so each state is found by simulating `finalize_trigger_book` as the admin, which needs the admin key in the dry run too. An account at a book's address that another program owns stops the run before anything is sent. Then run it again with `APPLY=yes`: it sets up each market that is not ready (`create_trigger_book`, `grow_account`, `finalize_trigger_book`), reads each one again and fails if any is still not ready. It is safe to repeat; a run with every book ready sends nothing. It needs only the admin key and the new program: it does not need a healthy price or the crank. Each book is 7,174,392 bytes and costs about 0.23 SOL of rent, paid by the exchange: check the exchange's lamports cover every perp market's book first. Readback: the dry run says every perp market is ready. A ready book's version, capacity and exact length can be checked only once the layout is active, so repeat the dry run after step 7.
6. **Scan the seats.** `make mainnet-layout MAINNET_PROGRAM_ID=$ID` is the dry run: it shows where the scan stands and what it would do, and sends nothing. With `APPLY=yes` it runs `scan_seat_layout` over the ledger in ranges of `SCAN_SEATS` seats (2,048 by default; a call that runs out of compute is followed by one for half as many), from the cursor the scan keeps in its own account, so an interrupted run resumes where it stopped. The scan requires every seat, free and reserved ones included, to hold zero in the bytes this release reuses (`DESIGN.md` section 9) and refuses with `SeatLayoutUnexpected` on the first that does not, without advancing and without saying which seat. That is a stop, not something to repair: do not activate, tell whoever owns the release, and abort by redeploying the earlier build. The first call creates the scan's account. Readback: the dry run says `N of N seats read, complete` with N the ledger's seat capacity.
7. **Activate (point of no return 1).** `make mainnet-layout MAINNET_PROGRAM_ID=$ID APPLY=yes ACTIVATE=yes`. It is refused unless the exchange is paused and the scan has read exactly as many seats as the ledger holds. Do not run it until you have the forward-fix build and signer path ready and the time of the abort has not passed. Readback: `make mainnet-status` says the layout is `NWX3, active`; then run the dry run of step 5 again, which now also checks each ready book (version, capacity, exact length) and must still say ready.
8. **Rebind each market and the USDC guard (point of no return 2).** `make mainnet-set-price-source MAINNET_PROGRAM_ID=$ID` for the dry run, then again with `APPLY=yes`. It sends `set_price_source_v2` for SOL-PERP (feed 6) and `set_quote_source_v2` for the USDC guard (feed 7), each only if it is not already bound as launched, after checking both MagicBlock accounts as the program does and that the new feed's print is fresh. Whether the first sync waits `min_publish_gap` from the old mark depends on whether the book holds positions or orders, which the sealed book does not show, so the dry run prints that wait as a condition; after the rebind the tool sends the first sync, reads the market back and says whether it was accepted. The rebind also zeroes the market's reserved bytes, which held the earlier build's liquidation age, and `resume_market` is refused with `MarketNotRebound` until it has been done, so a market that already reads as bound to the right feed still needs the rebind: the tool reads those bytes, and says the market "will be rebound" and sends `set_price_source_v2` while they are not zero, whatever the feed. It reads the market back after the send and fails unless the feed is the launch feed and the bytes are zero. If step 11's resume is still refused with `MarketNotRebound`, the rebind did not land, and you stop there. A market with positions keeps its mark across the rebind and reads as settling, so withdrawals and `resume_market` are refused until a sync from the new account is accepted. A first price within `max_move_bps` of the kept mark heals it; a farther one opens a dislocation and the mark stays put. Readback: `make mainnet-status` shows the market bound to feed 6 and the guard to feed 7.
9. Start the new crank, second crank and keeper (step 9 of the launch), from the same commit as the program. They read MagicBlock's accounts only and need no price-service key or token. Let the crank sync both. In the same window, after activation and before the market is resumed, the sim service (`sim-noirwire`) and the trading terminal (`terminal-noirwire`) go live on client 0.11.0: a 0.9 or 0.10 client is refused by the upgraded program and misreads its seat views, and a 0.11 client does not match the earlier program, so neither can go out before the window or be left until after it. Until this step the sim runs on the older client, and from activation (step 7) it stops working until it is replaced; that is expected while the exchange is paused. In `infra-noirwire` the pins that move, in `inventory/group_vars/all.yml`, are `orderbook_commit` (the crank, second crank and keeper) and `sim_commit` (the sim). Both are built from the worktrees `orderbook-noirwire-k3s` and `sim-noirwire-k3s` (`orderbook_checkout`, `sim_checkout`), which must be on the new pins and clean, or `make k3s-deploy` refuses before it touches a node. The program file the crank and keeper compare against (`orderbook_built_program`) is read from the `orderbook-noirwire-k3s` worktree, at `target/mainnet/$ID/noirwire_orderbook.so`, so the new build must be made there, at the pinned commit, with `make check-mainnet DECLARED_ID=$ID`; its sha256 must equal the file built in step 4, which is what is on mainnet. Then run `make k3s-deploy` in the infra repository: it creates the three Deployments again from the pins and, because `sim_commit` moved, replaces the sim as well (its book is empty while it starts). The k3s deploy has no wait for the house maker to quote, so there is nothing to skip for it, but it waits for every pod to be ready (the sim for up to 15 minutes, on its health route); if that times out, read `make k3s-logs SERVICE=sim`. Readback: `make k3s-status` shows crank, crank2, keeper and sim running on the new pods, and `make mainnet-status MAINNET_PROGRAM_ID=$ID` shows the mark a second or two old and the USDC guard passing.
10. **Set the price age and the move limit.** `max_price_age` is what MagicBlock's cadence allows: 10. Liquidation uses the same age, and is refused unless every market it values is healthy (not dislocated or settling). MagicBlock publishes about ten times a second with whole-second publish times, so a price older than 10 seconds is a stalled oracle. `make mainnet-update-market MAINNET_PROGRAM_ID=$ID MAX_PRICE_AGE=10` shows the change, and sends it with `APPLY=yes`; it writes every other limit, and both caps, back as they are. It takes only the launch's own figure, 10, because every other command checks the market against it. The program refuses a limit change while the market's price is not healthy, which is why this follows step 9's sync. `max_move_bps` is the limit that decides how far a wrong price can walk the mark in an hour (`SECURITY.md`, "The price source"), so it is chosen from the oracle's cadence and from what insurance covers (`RULES.md` section 12), and it must satisfy `max_move_bps < mm_bps - liq_penalty_bps`. For the rehearsal start at 150 bps per one-second step (the launch profile in `sdk/src/operator/profiles.ts` holds 250 until it is changed together with the figure `SECURITY.md` states, which a unit test holds to each other), and loosen it only after the rehearsal's cadence soak shows ordinary moves stay well inside it. Readback: `make mainnet-status` shows the age, and the market's limit if the change was sent.
11. **Check the mark, resume, unpause.** `make mainnet-markcheck MAINNET_PROGRAM_ID=$ID KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC>`. Only when it says a resume is safe, resume SOL-PERP with `make mainnet-market-status MAINNET_PROGRAM_ID=$ID STATUS=active KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC> APPLY=yes` (it repeats the check and refuses on a no), then unpause the exchange with `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=no KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC> APPLY=yes`, which runs the same check again and refuses on a no. Readback: `make mainnet-status` says the exchange is not paused and SOL-PERP is `status 0`. The window ends here.
12. **Compare the post-state with step 3's**: the same tokens with the same mints and custody addresses, each market with shortfall 0 and the status step 11 set, the lists as `ACCESS=show` printed them, and the `seats a day` count no lower than step 3's on the same day (it starts again from 0 on a new day). Deposits, withdrawals and cancels are not compared: users can send them during the window, as described above. Any other difference is an incident (`Incident checklist`), not something to explain away.

**After the window, an external price monitor.** The program bounds how fast a mark moves, not where it goes, and one oracle account that is consistently wrong in one direction walks the mark one step a second (`SECURITY.md`). So a monitor that is not the crank and shares nothing with it reads the market's mark and the median of the public exchanges' prices (as the mark check does) every few seconds, alerts the operator, and, past a deviation chosen with the caps and held for a few reads in a row, pauses the market with the admin key (level 3 above, or level 2 if exits matter more). Whoever holds the admin key decides before the window who may sign that pause and from where; the pause is the only automatic-looking defence this exchange has against a bad oracle, and it works only if someone or something acts on the alert.

**Going back.** Before step 7: redeploy the previous program binary, which you saved at step 2 of "Shipping an upgrade", as in its steps 5 to 8, with the exchange still paused, and check `make mainnet-status` against step 3's record as step 12 does; the trigger books and the scan's account stay, unused, and cost only their rent. The crank, second crank and keeper are still removed from step 2: put the old program file back at `orderbook_built_program` in the `orderbook-noirwire-k3s` worktree (its sha256 as step 3 recorded), have both worktrees on the old pins (the pins in `all.yml` have not moved), and run `make k3s-deploy` in the infra repository once the old build runs on mainnet again. After step 7: forward only, as above. There is no way back inside the program. Do not unpause on a mark you have not checked against the public exchanges with the mark check.

**What the rehearsal must show before the day** (it cannot be proven by the local tests): the hosted rollup loads a 7.17 MB trigger book beside the 10 MiB ledger in a transaction that names both, with six perp markets' books present, which also shows the rollup's accounts database holds six maximum-size books plus the ledger (the local test network needs its database raised for this, in the Makefile); the packet sizes of `DESIGN.md` section 8 hold at six perp markets on that rollup; how soon the rollup serves an upgraded binary; the scan completes on the real sealed ledger, in your range size, with the compute each call used; a real deposit and withdrawal with the 165-byte token account (`SECURITY.md`) go through; the oracle's cadence and the clock skew against the crank's soak; the abort before activation, run from the deployed binary, leaves the earlier build running on unchanged data; and the whole order above, with its times.

If MagicBlock's oracle is silent, the mark goes stale like any mark: increases, withdrawals by position holders and liquidations stop until it publishes again, which is a stoppage and not a loss. The crank prints one `ALERT` that the oracle has published nothing for N seconds and one `RECOVERED` when it is back. When it returns, the first price is compared with the mark: within `max_move_bps` of it, it becomes the mark at once; further, it opens a dislocation that a second price at least `min_publish_gap` seconds later settles, which leaves the market reduce-only until `resume_market`. Keep the market paused through both, run the mark check and resume with `make mainnet-market-status ... STATUS=active` (it refuses unless the check says a resume is safe). Do not clear the incident any other way.

To make the program final, so it can never be replaced, the multisig sets the upgrade authority to none. That cannot be undone; do it only when the program has run long enough that you will not need to change it.

## Moving the exchange to the next layout

The move takes an exchange on the current layout (`NWX3`) to the next one (`NWX4`) in place: the seats, books, markets and prices are read where they are and never written, and the program creates the next layout's accounts beside them. `docs/next-layout/06-cutover-gates-and-instruction-index.md` section 9.6 is what each step does and refuses. The move itself is one command, `make mainnet-next-layout`, which resumes from the record the program keeps, so a run that stops for any reason is run again, never patched by hand.

### The upgrade in stages

Do the stages in this order, each one complete and checked before the next.

| Stage | What | Steps | Check | Undo |
| --- | --- | --- | --- | --- |
| 1. Binary | Deploy the new program on the current layout. Every feature is off: the switches live in the root record, which does not exist yet. | 1 | `program bytes   the build at ...`, layout `NWX3, active`, SOL-PERP `status 0` | "Going back to the previous binary" |
| 2. State | Move the exchange to the next layout: freeze, create, count, switch. | 2 to 15 | step 11's decide step, then `NWX4` with the gates `0 (none)` (step 12) | before step 12: the abort (step 13), then the previous binary if wanted. After step 12: none, forward only. |
| 3. Features | Open the switches one at a time. | 16 to 26 | each step's own, and the gates | `ACTION=features CLOSE=<name>` |

The off-chain services move with the stages:

1. Stage 1: once the upgrade lands, the new crank, second crank and keeper images (`orderbook_commit`), then, or in the same `make k3s-deploy`, the infra repository's balance watcher change, never the watcher first (its `docs/k3s.md`, "Health files"). The sim and the terminal stay as they are.
2. Stage 2: the cranks and the keeper are removed before the freeze (step 9) and deployed again after the switch (step 14). Once the switch lands the old sim and terminal stop working.
3. Stage 3: the sim moves at step 19, the session bot before the first stock or metal market (step 24), the inbox crediting bot before bit 8 (step 25). The terminal must be the next layout's version before the unpause (step 21).

Before the date is set, read the pinned `sim_commit`: it must carry this release's client, and its `src/config/mainnet.ts` must not force `HOUSE_MAKER_RISK_RULES` on while `HOUSE_MAKER_PROGRAM_LAYOUT` is `1`. A sim that does refuses to start on mainnet with the layout switch, so step 19 cannot finish and step 21 has no house maker.

The steps are numbered once through the whole move. Each says what to run (Run), what shows it worked (Check), whether it can be undone and until when (Undo), and what users are told then (Users). Every admin step signs with `.keys/mainnet-admin.json` and refuses unless that key is the exchange's admin, so on the day the admin role is held by that key: no target here signs with a hardware wallet.

**Point of no return.** Step 12, the switch (`activate_layout_v4`). Until it, the abort of step 13 gives the current layout back, paused, with every seat, balance, position and resting order as the freeze found them. After it there is no abort, and repair is forward only. One thing is lost before it, in step 11, after the steps that create the next layout's accounts and before the census: every take profit and stop loss of the current layout is dropped, and neither the switch nor a later abort brings them back.

**The time budget.** From the pause (step 8) to the freeze, orders are refused and liquidations stop; deposits, withdrawals and cancels still work. From the freeze to the switch or the abort nothing works, `set_paused` included: no withdrawal, cancel or deposit credit. That frozen part is announced as one hour at most, and step 11 is aborted if it has not reached its decide step 30 minutes after the freeze (step 5 times it on the rehearsal). After the switch, cancels, withdrawals and liquidations run while the exchange is still paused, once the crank has made the marks fresh (step 14): on this build a liquidation lowers risk and reads no pause flag (`exit_env`), so a seat under maintenance can be taken over from the keeper's start. Deposits and new orders wait for the unpause (step 21). Steps 14 to 21 run back to back, so the span in which nobody can deposit or add margin while a seat under maintenance can be taken over is as short as the bots' start; the new markets and the margin rounds follow the unpause, live.

### What users are told, and when

Before the window (step 6), with its date, start and length:

- From the start of the window until the freeze, orders are refused and liquidations stop; deposits, withdrawals and cancels still work.
- During the frozen part, one hour at most, nothing works: no withdrawal, cancel or deposit credit. Withdraw what you need before it.
- Every take profit and stop loss is dropped during the frozen part and none comes back, after the switch or after an abort. They can be set again once trading reopens. A holder who wants protection through the window closes the position before it.
- Resting orders stay and may fill at the unpause at their old prices: cancel what you no longer want.
- After the switch an order fills at most 6 resting orders, and what it has left then is cancelled, never rested; a take profit or stop loss that fires fills at most 5, and what it leaves is tried again at a later pass. The bound is the same for every order, whatever it carries.
- After the switch, while the exchange is still paused, cancels and withdrawals work again, but deposits and new orders wait for the unpause. Liquidation works again too: on the new build it runs while the exchange is paused (it only lowers risk), though before the switch, on the earlier build, it was refused. Keep your margin above maintenance through the window, or reduce before it: a seat under maintenance can be liquidated as soon as the build is live.
- SOL-PERP's maintenance margin goes from 5% to 10% after the unpause, one point a day, each step announced a day ahead.
- The terminal must be the new version from the switch; older clients stop working.

At the unpause (step 21): trading is open, take profits and stop losses can be set again, and the dates of the margin steps. Before each margin step (step 22): its day and the new figure.

Before the first stock or metal market opens (step 24):

- While a stock or metal market is closed and its price stale (about 65 hours over a weekend, longer over a holiday), a position in it cannot be closed, and a withdrawal values it at the price it closed at: a loss counts in full and a gain counts as nothing until the market opens again. After seven days closed, or if its price was already stale at the close, the position blocks withdrawals of the whole account until the price is fresh (file 05 7.5 and 7.8 of `docs/next-layout`).
- Their hours follow the New York calendar; outside them only reducing orders are taken.

At an abort (step 13), before trading resumes: the move did not happen; whether the take profits and stop losses set before the window are kept (an abort before step 11's first `clear_triggers_v4` call keeps every one) or gone and must be set again; and when trading resumes.

### Before the window

1. **The build that carries the move.**
   - Run: steps 1 to 11 of "Shipping an upgrade or a hotfix", with the exchange on the current layout; its step 11 resumes SOL-PERP, so users trade normally until the window. Its step 9 rolls out this build's bot images. The infrastructure watcher's change that alerts on a keeper balance it cannot read goes out with those images or after them, never before: the keeper mainnet runs before them writes neither `signerLamports` nor `rollupFees` to its health file, so the watcher would alert from its first read.
   - Check: `make mainnet-status MAINNET_PROGRAM_ID=$ID` says `program bytes   the build at ...` for that file, the layout `NWX3` and SOL-PERP `status 0`. Keep its output with the release notes, to compare with after the move.
   - Undo: until the freeze, by deploying again the file saved at that procedure's step 2 ("Going back to the previous binary"). Never deploy while frozen: the record's length is pinned in the build, and a build that read it differently would refuse every step but the abort.
   - Users: the upgrade's own announcement; nothing about the move yet.
2. **Read whether the move can start.**
   - Run: `make next-layout-preflight RPC=$MAINNET_ROLLUP_URL SOLANA_RPC="$(cat .keys/mainnet-rpc-url)" PROGRAM_ID=$ID` (without `PROGRAM_ID` it reads the repository's own id). It loads no key and sends nothing.
   - Check: it prints the layout word, the pause, the seat capacity, the seats in use where the endpoint serves the sealed ledger (else `not readable here`), whether a shortfall sweep is under way, the perp markets, the heap each will need (two entries a seat: 84 growth steps and 16,463 entries at 8,192 seats), where the deposit cursor will start, and a verdict, and exits non-zero when the freeze would be refused. Before the pause the one refusal it may name is `the exchange is not paused`, which step 8 settles; fix anything else first. The move's own run makes the same check before it sends the freeze.
   - Undo: nothing was sent.
   - Users: nothing.
3. **Leave the deposit inbox alone until the switch.**
   - Run: nothing. No `sweep_inbox`, so no record bound for credit leaves the ring before the cursor exists, and on mainnet no opening or initialising of the inbox before the move.
   - Check: the move's run prints where the cursor starts at the freeze, before the meter step and before the switch, and an `ALERT` with the amount if a record bound for credit has left the ring. No sweep or refund stops the move: the cursor starts at the inbox's first record, or past the records that left the ring when every one was refunded (`docs/next-layout/03-deposits.md` 5.7). After such an `ALERT` the deposit route waits until `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=inbox-skip DEPOSITOR=<the record's depositor> APPLY=yes` moves each such record to its depositor's claim.
   - Undo: nothing is sent.
   - Users: a deposit made during the window waits for a credit after the switch.
4. **Fund the rent.**
   - Run: `make mainnet-float-topup MAINNET_PROGRAM_ID=$ID KEYFILE=<a funded wallet's key file> AMOUNT=<0.25, or 0.5 at 8,192 seats>`. The exchange's float on the rollup pays for every account the move creates: at 2,048 seats 23,953,408 lamports while frozen (the record, the sealed census, Root4, Stats4, seven risk pages, the meter, the deposit cursor, the sidecar, eight pool pages of 256 slots, the heap and the extension of SOL-PERP; file 06 9.6 itemises them) and 135,790,592 more for growing the pool pages to 4,400 slots after the switch, about 0.16 SOL in all. At 8,192 seats the frozen part is 94,832,128 lamports and the pages' growth 110,624,768 more, about 0.21 SOL; each further perp market's heap at 8,192 seats is 27,399,552 more (eleven, about 0.30 SOL), and at 34,492 seats a heap is 114,806,144. The permission accounts of the sealed ones come on top.
   - Check: it prints the float before and after and fails unless it rose by the amount.
   - Undo: no; the float stays the exchange's. The abort's `CLOSE=yes` (step 13) gives the rent of what the move created back to it.
   - Users: nothing.
5. **Rehearse and time the move; pick CAP.**
   - Run: first on the local network, on a clone of mainnet's exchange (`docs/REHEARSAL.md`): `make rehearse-facts RPC=$MAINNET_ROLLUP_URL SOLANA_RPC="$(cat .keys/mainnet-rpc-url)" PROGRAM_ID=$ID`, which reads mainnet's public facts (layout, seat capacity, the perp market's settings and mark, every account's size and the program's sha256) into `target/rehearsal/facts.json`, loads no key and sends nothing; then `make rehearse-migration FACTS=target/rehearsal/facts.json`, again with another `SEED=<n>`, and once with `SEATS=1000`. Each run drills an abort part way through the move, then runs the whole move, and checks every account and every seat's money to the atom. Then steps 8 to 24 on the devnet rehearsal at mainnet's seat count, with `make rehearsal-next-layout` and `make rehearsal-next-admin` in place of the mainnet targets. The soak (`docs/SOAK.md`, hours 31 to 72) runs the same steps on devnet with every bot and the `soak-*` targets, an abort first. Write down how long step 11 took from its freeze to its decide step and step 12 after it, and the keeper's `lastPassSeconds` from its health file at the seats in use expected on mainnet (step 23 sets `KEEPER_STEPS` from it). Pick CAP, in collateral atoms: the most the meter books after the switch, at least what the census finds the seats are owed (the move prints that figure at the meter step), with room for the deposits to come; after the switch only `ACTION=custody-cap` changes it, and only while custody covers the new cap.
   - Check: before the window opens, all of these hold. Every local run passed, with no check failing. Each report's `move.total.calls` is the call count step 11 gives at mainnet's seat capacity, and `move.total.rent` is within the rent step 4 funds at that capacity. The program sha256 the facts recorded is that of the build step 1 deployed. The devnet rehearsal reached `NWX4` and was unpaused with the house maker quoting, and step 11 reached its decide step within 30 minutes of its freeze. If any of them does not hold, do not set a date: a seed that fails is kept and run again until what it found is fixed.
   - Undo: neither rehearsal is mainnet, and the local one never leaves this machine.
   - Users: nothing.
6. **Announce.**
   - Run: publish the lines of "What users are told, and when" for before the window, with the date, the start and the length.
   - Check: it is out at least a day before step 8, on every channel users read.
   - Undo: a new date is announced the same way; a window is moved, never shortened without a word.
   - Users: this is the announcement.
7. **Have the forward fix ready.**
   - Run: nothing on mainnet. Keep a build of the release that can be deployed to the program by the upgrade authority within the hour, and its signers reachable for the whole window.
   - Check: the signers of the upgrade authority confirm they are available from step 8 until step 21.
   - Undo: nothing to undo.
   - Users: nothing.

### The window

8. **Pause first.**
   - Run: first the move's dry run, `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID`, which reads every address the move creates, on Solana and in the rollup, the permission of each sealed account included, and stops, naming each, if any already holds lamports or data (the rollup would refuse to create there, file 03 5.8 of `docs/next-layout`): do not pause while it names one. On an exchange not yet paused it then ends by asking for the pause, which is this step. Then `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=yes APPLY=yes`. Pause before stopping any service: removing the crank and the keeper first would leave the exchange live with no price sync and no liquidation. While paused no new shortfall sweep starts (`reconcile_shortfall` refuses to start one with 6030 `ExchangePaused`), and a sweep under way still runs to its end, so nobody can hold off the freeze by starting sweeps.
   - Check: the command reads back `paused`.
   - Undo: until the freeze, unpause as in "Pausing: who and how" (`PAUSED=no` with the mark check's figures).
   - Users: the window has started: orders are refused and liquidations stop; deposits, withdrawals and cancels still work until the freeze.
9. **Pause the alerts, let the keeper end its sweep, then stop the bots.**
   - Run: pause the checks of the crank, the second crank and the keeper at healthchecks.io and the cluster watcher's rows for them, so the window does not page anyone. Leave the keeper running for one full pass after the pause (its log gives the pass time), so a sweep it had under way ends; its later sweep calls are refused with 6030, which is expected. Then, in the infra repository: `make k3s-remove SERVICE=crank`, then `SERVICE=crank2`, then `SERVICE=keeper`. Leave the sim and the other services alone.
   - Check: `make k3s-status` in the infra repository lists no crank, crank2 or keeper pod.
   - Undo: until the freeze, `make k3s-deploy` there creates them again from the pins as they are, and the checks are resumed.
   - Users: nothing more.
10. **Look.**
   - Run: `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID`. The dry run loads no key and sends nothing.
   - Check: it prints `addresses` (none of those the move creates holds anything but the move's own account, read again now), `layout current, paused` and the `freeze_v4` instruction it would send, each account with its signer and writable marks. Stop if the layout or the admin is not what you expect. If it names an address that holds lamports or data instead, do not freeze: unpause as step 8's undo says.
   - Undo: nothing was sent.
   - Users: nothing.
11. **Freeze, build and decide.**
   - Run: `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID APPLY=yes CAP=<atoms>`, and write down the time of the freeze. It freezes, then runs every step up to the switch and stops there: the root record, six risk pages, the eight pool pages taken to the seats homed on each (32 calls), the sidecar (26), each perp's heap (21) and extension, then the clearing of every perp market's take profits and stop losses (64 calls at 2,048 seats), the census (2) and the meter: 155 calls. Every step that creates an account but the meter comes before the clearing, so a create step the rollup refuses leaves every take profit and stop loss in place for the abort; before the meter it reads the two addresses the meter creates again and stops, naming one, if it holds lamports or data. At 8,192 seats with one perp: pool pages 104, sidecar 103, heap 84, clearing 256, census 8, 565 calls; the costliest of each step stays under 315,000 compute units at that size (`make test-migration-8192`, `docs/next-layout/README.md` 5). A run with `ACTIVATE=yes` on its line is refused here, before anything is sent. If it stops on a refusal, find the code in the table below; for anything else, run the same line again.
   - Check: after each step it prints the record, `triggers cleared on 1 of 1 perp markets; census at seat 2048 of 2048, ended; booked <atoms>` when it is done. Its last lines are the decide step: the meter's booked figure and the collateral custody balance read at that moment (or `not readable here` where the rollup does not serve the custody account; then the meter step's own check, which refused a custody balance below what it books, is the comparison). `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID` then says `layout frozen` and `next activate_layout_v4`.
   - Undo: the abort of step 13, until step 12. Abort if anything at the decide step is not as expected, and abort if the decide step is not reached 30 minutes after the freeze. An abort before the first `clear_triggers_v4` call keeps every take profit and stop loss; the ones the clearing dropped do not come back either way.
   - Users: the frozen part has started; nothing works until the switch or the abort, at most an hour.
12. **Switch. This is the point of no return.**
   - Run: `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID APPLY=yes ACTIVATE=yes CAP=<atoms>`. A switch refused with 6293 found a stored cursor other than the one the meter step writes for the inbox as it stands (the ring lapped since the meter step); the command writes the cursor again and switches, which is why it needs CAP.
   - Check: it reads back `NWX4`: `the next layout is active, paused, every feature bit off`. Then `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features CLOSE=core4` (no `APPLY=yes`, sends nothing) must stop with `The gates are 0 (none) already`.
   - Undo: none. From here repair is forward only, with the build of step 7.
   - Users: the move is done; the exchange stays paused while the bots start, and cancels and withdrawals come back with step 14.
13. **Abort, only before step 12.**
   - Run: `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID APPLY=yes ABORT=yes`; without `APPLY=yes` it prints the `abort_migration_v4` instruction it would send and sends nothing. The accounts the steps created are kept with their rent and are taken up again by the next freeze, which starts every step again. If the move is not to be tried again soon, `make mainnet-next-layout MAINNET_PROGRAM_ID=$ID CLOSE=yes` lists every one the rollup still holds and the first `close_moved_account_v4` it would send, and with `APPLY=yes` closes each, sealed ones with their permission, and the rent goes back to the exchange's float (file 06 9.6). It runs only on the current layout. Then resume as after any pause: `make k3s-deploy` in the infra repository, resume the paused checks, and check the mark, resume and unpause as in step 11 of the trigger release above. The abort reads no record, so it works even if the program was deployed again while frozen. The exchange cannot be undelegated while frozen (`undelegate_exchange` is refused), so the rollup holds it from the freeze to the switch or the abort.
   - Check: it reads back `layout current, still paused`. Seats, balances, positions, resting orders, markets and custody are exactly as the freeze found them.
   - Undo: a later freeze starts the move again from step 8.
   - Users: before trading resumes, the lines for an abort in "What users are told, and when".

### After the switch

The exchange is paused with every feature bit off. Cancels and withdrawals run while paused, and a withdrawal by a seat with a position needs a fresh mark, so the bots come first; a liquidation runs while paused on this build (`liquidate_v4` lowers risk, as cancels and withdrawals do; it was refused with `ExchangePaused` only on the earlier build, before the switch), so the keeper's liquidation round may land before step 21 and needs a fresh mark like any other call. Nobody can deposit or place an order until step 21, so steps 14 to 21 run back to back; the margin rounds and the new markets follow the unpause, live. The program refuses a rise of maintenance margin while the exchange is paused (326 `MarginRiseWhilePaused`, file 05 5.3 of `docs/next-layout`), since no seat can then add margin or reduce before the liquidation that follows the unpause, and it lands a rise only when the same update is sent again a full day after it was announced, a day in which neither the exchange nor the market was paused (327 `MarginRiseNotDue`).

14. **Start the bots.**
   - Run: in the infra repository, with `orderbook_commit` and the program file moved to the release as step 9 of the trigger release above describes, `make k3s-deploy`. Resume the checks paused at step 9. Bots and monitoring go out in that order: the watcher's alert on a keeper balance it cannot read is applied with these images or after them, never before (step 1), since a keeper older than this release writes neither `signerLamports` nor `rollupFees`.
   - Check: `make k3s-status` there shows crank, crank2 and keeper running; `make k3s-logs SERVICE=crank` shows `synced` rounds for every market and the USDC guard; the keeper's log shows its sweeps, and its health file `lastPassSeconds`, `signerLamports` and `rollupFees`.
   - Undo: `make k3s-remove SERVICE=<name>` there stops one; nothing on chain changes.
   - Users: cancels and withdrawals work again.
15. **A keeper for each 1,200 seats in use.**
   - Run: only when the seats in use pass about 1,200: one keeper sweeps about 1,280 seats in use at twelve positions within the three seconds of `keeper_steps` 3, and a full table of 2,048 in 4.75 s to 4.81 s (`docs/next-layout/README.md` 5.1). For each further 1,200 or so run one more keeper, each with `KEEPER_SHARD=<index>/<keepers>` (`0/2` and `1/2` for two), its own `KEYS_DIR` on its server and so its own key, and its own seat. Make the new keeper's key here, `solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-keeper-<index>.json`, mount it as `mainnet-keeper.json` in that keeper's own `KEYS_DIR` on the server, and fund its seat: `make mainnet-keeper-deposit MAINNET_PROGRAM_ID=$ID KEYFILE=<a funded wallet's key file> AMOUNT=<whole USDC> GATE_KEYFILE=.keys/mainnet-gate.json KEEPER_KEYFILE=.keys/mainnet-keeper-<index>.json`, which opens that keeper's view, co-signed by the gate key and that keeper's key, when it has none, then deposits with `deposit_v4` to that keeper's seat. The target sets its own `KEYS_DIR`, so a `KEYS_DIR` given to make does not reach the command, and without `KEEPER_KEYFILE` it funds the first keeper's seat. Only index 0 sends the reconcile and the covers.
   - Check: the command prints `keeper` with the public key it funded and the key file it read it from: it must be `solana-keygen pubkey .keys/mainnet-keeper-<index>.json`, never the first keeper's `solana-keygen pubkey .keys/mainnet-keeper.json`; stop if it is the first keeper's. The deposit reads the custody meter's inflow back and fails unless it rose by the amount. The new keeper's first log line names the same public key, it does not stop with `has no seat`, and its log shows its share of the sweep.
   - Undo: the deposit is that keeper's collateral; only its own withdrawal takes it out.
   - Users: nothing.
16. **Grow the pool pages.**
   - Run: `for page in 1 2 3 4 5 6 7 8; do make mainnet-pool-pages MAINNET_PROGRAM_ID=$ID PAGE=$page TO_SLOTS=4400 APPLY=yes || break; done`. Each run grows its page, 80 slots a call, from the capacity it has up to 4,400, publishes the supply and reads it back after every call, and stops on a refusal with nothing more sent, so after a dropped connection the same line is run again and adds nothing to a page already grown. It loads no key without `APPLY=yes`.
   - Check: `make mainnet-pool-pages MAINNET_PROGRAM_ID=$ID` prints each page's capacity of 4,400 and its free slots where the rollup serves the sealed page, else the figures the root record last published.
   - Undo: no; a grown page keeps its slots and its rent, which is harmless.
   - Users: nothing.
17. **Open bit 0, then bit 9 with the planned gaps, still paused.**
   - Run: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=core4 APPLY=yes`, check the gates ("The feature switches"), then the same line with `OPEN=sessions` and check again. Both are harmless while paused: every admission call is refused while the exchange is paused, a take profit or stop loss needs bit 2, and bit 9 gates only the closing of a stock or metal session. `create_market_v4` needs bit 0, and giving a market its extension needs bit 3 or bit 9; bit 9 is the one that starts no funding clock. Do not open bit 3 (`new_funding`) here. In the same step write the sizing settings, which hold each group's planned gap: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals> APPLY=yes`, with the figures step 23 gives. While bit 9 is set a withdrawal values a position on a closed market at the edge of its group's planned gap, and a group whose gap is 0 gives it no price, so without the gaps every withdrawal by a seat holding a position on a closed market is refused `StalePrice` (file 05 7.5 of `docs/next-layout`). Writing the settings checks no market: that waits for bit 10 (step 23).
   - Check: each run prints the gates before and after by name and reads them back; the sizing settings read back with a gap above 0 for every group.
   - Undo: `ACTION=features CLOSE=<feature>` at any time; clearing an optional bit never blocks a cancel, reduce, fire, reap, withdrawal, release or liquidation. The settings are written again the same way, never with a gap of 0 while bit 9 is set.
   - Users: nothing.
18. **Top up the insurance, where the plan says to.**
   - Run: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=fund-insurance AMOUNT=<whole USDC> APPLY=yes`. It moves the admin's USDC from Solana into the rollup and funds the insurance seat with `fund_insurance_v4`.
   - Check: it reads back what it funded and fails if the funding did not land.
   - Undo: no: insurance, once funded, cannot be withdrawn.
   - Users: nothing.
19. **Give the house maker its budget.**
   - Run: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=new_claims APPLY=yes`, check the gates, then `OPEN=shared_budget`, check the gates, then `ACTION=shared-budget SEAT=<the house maker's seat> SHOW_CAP=<atoms> APPLY=yes` (`enable_shared_budget_v4`). Then in the infra repository pin the `sim_commit` checked above (with its `sim-noirwire-k3s` worktree on it), set the sim's `HOUSE_MAKER_PROGRAM_LAYOUT` to `"1"`, run `make k3s-deploy`, and `make k3s-stop-maker MODE=resume`.
   - Check: the action reads the root record back and fails unless it names that seat as the house seat; the sim's `/v1/health/trading` route answers 200 once it is ready to quote (infra `docs/k3s.md`, "The order to switch things on", step 5). The unpause of step 21 refuses while no house seat has a shared budget.
   - Undo: `ACTION=features CLOSE=shared_budget` stops new shared orders; the seat keeps its budget.
   - Users: nothing.
20. **Take profits and stop losses come back.**
   - Run: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=attached_exits APPLY=yes` (bit 2 needs bit 1 and every perp market's heap, `require_heaps_hold`).
   - Check: the gates read back with `attached_exits`.
   - Undo: `CLOSE=attached_exits`; closing it never blocks a cancel, fire or reap.
   - Users: with the unpause, that take profits and stop losses can be set again.
21. **Unpause, with SOL-PERP alone.**
   - Run: `make mainnet-markcheck MAINNET_PROGRAM_ID=$ID KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC>`, and only when it says a resume is safe, `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=no KEEPER_EVERY=1 INSURANCE_HELD=<whole USDC> APPLY=yes`, which repeats the check and refuses on a no. `INSURANCE_HELD` is the insurance seat's collateral in whole USDC, which the dry run of step 23's `ACTION=sizing` line prints in atoms where the rollup serves the ledger. On the next layout the unpause names the root record and the extension of every market that has one, so it is sent as the rollup's larger transaction (it holds all 56); `make mainnet-pause PAUSED=yes` is refused, in its dry run as well, whenever the unpause it calls for could not be built, so a pause is never one this tooling cannot undo. The program refuses the unpause with 306 `PauseNotSettled` until every running funding clock has settled since the pause; the crank's funding update does that each minute, so wait a minute and send it again.
   - Check: the command reads back `not paused`; the sim's log shows quotes on SOL-PERP.
   - Undo: `PAUSED=yes` at any time.
   - Users: the lines for the unpause in "What users are told, and when". The window ends here.

### After the unpause, live

22. **SOL-PERP's maintenance margin, one round a day.**
   - Run: five rises of 100 bp, one a day. The program takes a rise in two sends of the same update (file 05 5.3): the first announces it on chain and changes nothing else, and the same update sent again a full day later, a day in which neither the exchange nor SOL-PERP was paused, applies it. Each send is made while the market is reduce-only: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=market-status MARKET=0 STATUS=reduce-only APPLY=yes`, then `ACTION=update-market MARKET=0 MM_BPS=<the stored figure plus 100> APPLY=yes`, then `ACTION=market-status MARKET=0 STATUS=active KEEPER_EVERY=<the keeper's> APPLY=yes`, which fetches SOL's outside price itself. A restriction takes one rise, so a day's application and the next announcement are two such rounds, the announcement after the application's resume. Run each update without `APPLY=yes` first: its `this send` line says whether it announces or applies, and when the figure was announced. The stored 500 reaches the launch 1,000 in five rises (file 05 3.4 and 5.3). The program refuses a rise while the exchange or the market is paused, and an application before its day (`MarginRiseNotDue`); a pause inside the day starts it again at its end.
   - Check: an announcement reads back as the extension's announced figure with `mm_bps` as it was; an application reads back the new `mm_bps` and no announcement; after the fifth the market reads `mm_bps` 1,000.
   - Undo: a rise is lowered back at once, at any time. An announcement is taken back by `ACTION=update-market MARKET=0 MM_BPS=<the stored figure>`; one never taken back still lands whenever that figure is sent.
   - Users: each rise's figure and the earliest time it lands, when it is announced.
23. **The sizing settings, then bit 10.**
   - Run: the settings step 17 wrote, written again when the keepers' pass time has moved since: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals> APPLY=yes` (`set_sizing_v4`, `docs/next-layout/08-loss-bounds.md` 2.1), with `KEEPER_STEPS` the keepers' `lastPassSeconds` rounded up, at most 6, and every group's gap above 0, since bit 9 is set (step 17). After the fifth round of step 22, `ACTION=features OPEN=sizing APPLY=yes`. At three keeper steps a market at 500 bp does not fit, and once bit 10 is set a market is created only if it fits, with a cap of one lot, raised with `ACTION=update-market`.
   - Check: the dry run prints every perp market's margin use over the keeper's steps, what a gap of its group costs at its cap and mark, and each group's loss against its share of the insurance seat; lower the caps of a group that does not fit, or `max_move_bps`, until it fits. The settings and the bit read back.
   - Undo: the settings are set again the same way; `CLOSE=sizing`.
   - Users: nothing.
24. **Each new market, live and restricted until checked.**
   - Run: for each market of the launch list, `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=create-market MARKET=<its id> OPEN_INTEREST_CAP=<lots> APPLY=yes`, which creates it, grows its book and tape, and finalises it and restricts it to paused in one transaction, so it never stands active; a run that stopped after the create is run again with the same line. Then `ACTION=heap MARKET=<id> APPLY=yes`, again until it says the heap is full, and `ACTION=market-ext MARKET=<id> APPLY=yes`. Then `ACTION=market-status MARKET=<id> STATUS=active KEEPER_EVERY=<the keeper's> APPLY=yes`, which fetches the market's own public sources (level 2 above) and prints each one's price, or why it was skipped. When fewer than two of them answer with a fresh price it refuses, and only then is the price typed, `REFERENCE=<the price in USD of one whole base token on a public exchange, now> REFERENCE_OVERRIDE=yes`, an override the command prints first, read by a second person against a second exchange before `APPLY=yes`. A stock or metal market only once a week of the recorder's prices for its feed has been read, its hours checked against the exchange's notices, the session key named (`ACTION=session-authority AUTHORITY=<the session key>`), and the session bot running as infra's `sessions` workload (`sessions_enabled`, infra `docs/k3s.md`, "The order to switch things on", step 4), never on a machine that sleeps.
   - Check: each run reads back. The resume refuses a market without its heap or its extension, a feed that is not healthy or is older than its max price age, a mark more than 100 bp from the outside price, the USDC guard not passing, a recorded shortfall, insurance that does not cover the cap, the admin holding the upgrade authority, and a keeper not funded or not seen running.
   - Undo: `ACTION=market-status MARKET=<id> STATUS=paused` or `reduce-only` at any time; a created market is never deleted.
   - Users: before the first stock or metal market, the lines for those markets in "What users are told, and when".
25. **The deposit inbox's crediting bot, before bit 8.**
   - First, the claim book, which holds every claim (`docs/next-layout/03-deposits.md` 3.4 and 5.8) and has to exist before base intake opens or any record is marked for credit: the exchange's float needs 12,585,600 lamports more (`make mainnet-float-topup`, step 4), then `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=claim-book APPLY=yes` creates the book and grows it to 8,192 entries, 39 calls, each read back; a run that stopped is run again and resumes from the length it reads. Check that the book reads back at 393,240 bytes with a count of 0. A network that ran the inbox route before the book also needs `ACTION=legacy-claims` to find none of the earlier per-depositor claims, with the result recorded ("Upgrading with claims outstanding" in 03 5.8); a network with no deposit cursor never had one. From then on `ACTION=inbox-mark` marks within the book's room (03 4.4) and gives back on the base chain what it has no room for.
   - Run: only when the inbox route opens, which file 06 section 15 puts last, after the custody cap's stage 2, and only once every precondition of `docs/next-layout/03-deposits.md` 14.1 is confirmed in writing. In the order of its precondition 5: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=inbox-setup SWEEP_TO=<the USDC token account sweeps pay> MIN_DEPOSIT=<atoms>` and `ACTION=inbox OPEN=no MIN_DEPOSIT=<atoms>`, which the command prints for the multisig to sign; then the cursor's mode 1, `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=inbox-mode MODE=1 APPLY=yes` (`set_inbox_mode_v4`, signed by the admin key). Then the bot, rehearsed first with `make rehearsal-inbox-credit`: `solana-keygen new --no-bip39-passphrase --silent --outfile .keys/mainnet-inbox-credit.json`, a key of its own that no other service holds, and a little SOL to its address on Solana for the fees of the refunds it pays. In the infra repository: the key's contents as `vault_inbox_credit_key` and its own healthchecks.io check as `vault_healthcheck_url_inbox_credit` in the secrets, `inbox_credit_enabled: true`, `inbox-credit` in `k3s_services` on exactly one rented node, then `make k3s-inbox-credit` there, which runs the image's `inbox-credit` command ("Running the crank or the keeper from the image" below). Only then `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=inbox_credit APPLY=yes` (bit 8, which needs bit 0), and last `ACTION=inbox OPEN=yes MIN_DEPOSIT=<atoms>`, printed for the multisig. The bot sends `inbox_credit_v4`, `inbox_claim_v4` and `refund_deposit`, which anyone may send, and nothing else (`docs/next-layout/03-deposits.md` 5.9).
   - Check: the features action reads the gates back with `inbox_credit`; the bot's first log line reads `crediting the deposit inbox on mainnet as <its address>`; its health file's `inbox` reads `waiting` 0 and `alerting` false. Every record waits for the inbox admin's mark (`ack_inbox`, signed by the multisig), which no bot sends: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=inbox-mark` reads each pending depositor's view at finalized commitment and prints the marks for the multisig to sign. So the bot credits only as fast as the multisig marks: after a first small deposit, have it marked and watch it reach its seat, about a minute after the deposit plus the time to the mark. While a record waits for its mark the health file's `markWaitSeconds` grows and nothing pages until `INBOX_MARK_ALERT_AFTER` (six hours). Once `occupancy` reaches 64 the bot alerts: have the multisig sweep (`ACTION=inbox-sweep`) and the refunds paid. A refund the bot cannot pay (the depositor closed or froze its associated token account) alerts after five minutes with `ALERT inbox: the refund of record <seq> ...`; pay it to another token account of the USDC mint with the depositor as owner and no delegate. First leave `TO` out: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=inbox-refund SEQ=<seq>` looks for a token account the depositor already holds and can take the refund, and uses it, then the same line with `APPLY=yes`; no rent is paid. Only where it says the depositor holds none, make one, once (anyone may create it without the depositor's signature, a new account from a fresh keypair, since a frozen associated token account stays frozen) and send the line with `TO=<that token account>`. The rent of that account is the operator's and the depositor, as its owner, can close it and keep the rent, so a depositor is given an account once: if the same depositor needs a second refund and holds no account, ask it to open its own token account and use `TO` then, rather than paying rent again. The bot never creates that account itself.
   - Undo: close the base first, `ACTION=inbox OPEN=no MIN_DEPOSIT=<atoms>` for the multisig, then drain as 14.1 precondition 5 says: every record marked, the cursor past each, the refundable ones refunded and the rest swept and acknowledged; only then `ACTION=features CLOSE=inbox_credit` and mode 0 (`ACTION=inbox-mode MODE=0`). Stopping the bot (`make k3s-inbox-credit-remove` in the infra repository, then `inbox-credit` out of `k3s_services`, or the next `make k3s-deploy` puts it back) stops crediting and moves no money.
   - Users: deposits can be made on Solana into the inbox; each is credited to the depositor's seat about a minute after it lands and once it is marked, and one that cannot be credited (no usable view, no free seat) goes to a claim the depositor credits to its seat or takes back.
26. **The other switches, one a stage.** Open only those the launch is to have, each when its feature launches (file 06 section 15), in this order; the rest stay off. Each is `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=<name> APPLY=yes`, then its check, before the next one. Users: each feature as it launches.

   - **26a. `new_funding`** (bit 3, needs no other bit).
     - Run: once the funding settings of every market with an extension are checked, `OPEN=new_funding`.
     - Check: the gates; the crank's log and the `fundingFailures` of its health file show no failed funding update over the next minutes.
     - Undo: `CLOSE=new_funding`; every market goes back to the current funding rule.
   - **26b. `group_caps`** (bit 11, needs `sizing`, step 23).
     - Run: `OPEN=group_caps`.
     - Check: the gates.
     - Undo: `CLOSE=group_caps`.
   - **26c. `profit_wait`** (bit 12, needs `group_caps`).
     - Run: first store the figures, `ACTION=loss-settings PROFIT_WAIT=<seconds> DEAD_AFTER=<seconds> APPLY=yes` (bounds under "The admin command's actions"; `DEAD_AFTER` at most 19,800 while a stock market is listed), then `OPEN=profit_wait`. Read the rollback conditions under `ACTION=loss-settings` first: they bind later upgrades.
     - Check: the dry run of the same `loss-settings` line shows the stored figures; the gates.
     - Undo: `CLOSE=profit_wait`; the withdrawal hold comes back.
   - **26d. `group_wait`** (bit 15, needs `profit_wait`).
     - Run: decide first, since from the first stamped page no earlier build can be deployed over this state. Wait until no perp market is unsettled and the profit wait after the last one has passed, then `OPEN=group_wait`.
     - Check: the gates.
     - Undo: `CLOSE=group_wait` returns to the exchange-wide wait at once; it does not clear the stamps.
   - **26e. `house_first`** (bit 13, needs no other bit; it acts only with the house seat of step 19).
     - Run: `OPEN=house_first`.
     - Check: the gates.
     - Undo: `CLOSE=house_first`.
   - **26f. `wind_down`** (bit 14, needs no other bit, but `DEAD_AFTER` stored).
     - Run: once the keeper runs, `ACTION=loss-settings` with `DEAD_AFTER` (and the `PROFIT_WAIT` in force), unless 26c did it, then `OPEN=wind_down`. It gives users nothing to call; open it so that a market whose feed stops for good can be wound down without first waiting on a switch ("The admin command's actions", the wind-down).
     - Check: the gates.
     - Undo: `CLOSE=wind_down`. A market already wound down stays wound down.
   - **26g. `isolated_margin`** (bit 4, needs `core4`).
     - Run: `OPEN=isolated_margin`. No target here moves a seat to isolated margin.
     - Check: the gates.
     - Undo: `CLOSE=isolated_margin`; a bucket that exists can still be emptied, repaid and returned to cross.
   - **26h. `vault`** (bit 6, needs `new_claims`). Not at launch.
     - Run: `OPEN=vault`. The vault itself is created separately (`ACTION=vault-init`), closed.
     - Check: the gates.
     - Undo: `CLOSE=vault`; cancels, withdrawal requests, closes and claims still work.

   `inbox_credit` (bit 8) is step 25.

### The feature switches

There are fifteen. All are off after the switch. A run opens one (`ACTION=features OPEN=<name>`), and the program refuses one whose prerequisite is closed. Closing a prerequisite stops everything that needs it without clearing those bits, so opening it again brings them back: close the dependents by name too (`CLOSE=a,b`) when they are to stay off. Closing a bit never blocks a cancel, a reduce, a withdrawal or a liquidation.

The check for any of them: `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=features OPEN=<name>` without `APPLY=yes` sends nothing. Once the bit is set it stops, exiting non-zero, with `The gates are <word> (<names>) already`, and `<name>` is among the names. (The `APPLY=yes` run also reads the gates back and fails unless they are what it sent.) After a `CLOSE`, `ACTION=features CLOSE=<name>` without `APPLY=yes` stops the same way and the names no longer include it.

| Order | Bit | Name | Needs | Step |
| --- | --- | --- | --- | --- |
| 1 | 0 | `core4` | nothing | 17 |
| 2 | 9 | `sessions` | nothing | 17 |
| 3 | 1 | `new_claims` | `core4` | 19 |
| 4 | 7 | `shared_budget` | `new_claims` | 19 |
| 5 | 2 | `attached_exits` | `new_claims`; a full heap on every perp market | 20 |
| 6 | 10 | `sizing` | stored sizing settings within bounds | 23 |
| 7 | 3 | `new_funding` | nothing | 26a |
| 8 | 11 | `group_caps` | `sizing` | 26b |
| 9 | 12 | `profit_wait` | `group_caps` | 26c |
| 10 | 15 | `group_wait` | `profit_wait`; no profit waiting | 26d |
| 11 | 13 | `house_first` | nothing | 26e |
| 12 | 14 | `wind_down` | a stored `DEAD_AFTER` | 26f |
| 13 | 4 | `isolated_margin` | `core4` | 26g |
| 14 | 6 | `vault` | `new_claims` | 26h |
| 15 | 8 | `inbox_credit` | `core4`; the inbox set up and its bot running | 25 |

### The admin command's actions

Every action of `make mainnet-next-admin MAINNET_PROGRAM_ID=$ID ACTION=<action> ...` works the same way: without `APPLY=yes` it loads no key, sends nothing and prints the instruction it would send, each account with its signer and writable marks; with `APPLY=yes` it signs with the admin key, simulates first, stops on a refusal with nothing sent, sends, and reads the result back. Do not send these instructions any other way.
- A feature bit: `ACTION=features OPEN=<feature>` opens one, `ACTION=features CLOSE=<feature,feature>` closes those named, by these names: bit 0 `core4`, 1 `new_claims`, 2 `attached_exits`, 3 `new_funding`, 4 `isolated_margin`, 6 `vault`, 7 `shared_budget`, 8 `inbox_credit`, 9 `sessions`, 10 `sizing`, 11 `group_caps`, 12 `profit_wait`, 13 `house_first`, 14 `wind_down`, 15 `group_wait` (profit waits by market group, file 08 4.2; it opens over 10, 11 and 12, and only while no profit waits across the exchange, `GroupWaitUnsettled`). No other bit changes, so a typo cannot close a feature it did not name; a name that is not a feature, the whole gate word (`GATES`) and two features to open in one run are refused before anything is sent. One newly set bit a run, each after its prerequisites (the program refuses one out of order). It prints the gates before and after by name, and after sending reads them back and fails unless they are the word it sent.
- The sizing settings: `ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals>` (steps 17 and 23; section 2.6 of `docs/next-layout/08-loss-bounds.md` has the launch table). `KEEPER_STEPS=3` holds only while each keeper covers about 1,200 seats in use or fewer (08 2.2): one keeper's pass over a full table of 2,048 took up to 4.81 s, two keepers' up to 2.34 s. With bit 10 set, `ACTION=update-market` names the ledger and every risk page the check reads.
- A market's status: `ACTION=market-status MARKET=<id> STATUS=<active, reduce-only or paused>`. `STATUS=active` is the resume, and runs the mark check's checks (level 2 above): the outside price is fetched from the market's own public sources, under three rules. A quote counts only when its source stamps it with a time and that time is no more than 120 seconds from this machine's clock: a source that stamps none (Kraken and Gate give none) or a stale stamp (a closed market's last trade) is left out. The quotes that count must be at least two, and they must agree: the highest may not be more than 100 bp of the lowest above it, with two quotes, three or more, so a median is never taken of prices that disagree. And the price is typed, as an override, `REFERENCE=<the price in USD of one whole base token on a public exchange, now> REFERENCE_OVERRIDE=yes`, printed on an `OVERRIDE` line, only when the sources cannot give an answer under those two rules: the sources are asked even then, and an override given while they answer is refused, naming the price they gave; it refuses a market without its heap or its extension, a feed that is not healthy or is older than the market's max price age, a mark more than 100 bp from the outside price, the USDC guard not passing, a recorded shortfall, insurance short of the cap, the admin holding the upgrade authority, and a keeper not funded or not seen running.
- A market's limits: `ACTION=update-market MARKET=<id>` with any of `OPEN_INTEREST_CAP`, `POSITION_CAP`, `MAX_PRICE_AGE`, `IM_BPS`, `MM_BPS`; every other limit is written back as the market has it, and the dry run prints each figure before and after. It refuses figures that make no sense (a cap of 0, a position cap above the open interest cap, a max price age outside 1 s to a day, margins outside their bounds), a margin change while the market is not restricted, a maintenance rise of more than 100 bp, any maintenance rise while the exchange or the market is paused or on a market with no extension, and a cap more than doubled unless `OVERRIDE=yes` after the mark check shows insurance covers it. A rise of `MM_BPS` takes two sends of the same line (file 05 5.3 of `docs/next-layout`): the first announces the figure in the market's extension and lands nothing else of the line, and the same line sent again a full day later, a day in which neither the exchange nor the market was paused, applies all of it (before then the program refuses it, 327 `MarginRiseNotDue`). A send that does not raise maintenance takes back a standing announcement, so a cap or an initial margin changed during a rise's day costs the rise a new announcement and a new day. The dry run prints, on a `this send` line, which of the two a send is, or that it takes back an announcement, from the figure the extension has announced; the read-back takes an announcement (the figure announced within the last day, `mm_bps` as it was) or an application (every figure as sent, no announcement standing).
- Access lists: `ACTION=market-access MARKET=<0 to 7> MAKERS=<listed or open> TAKERS=<listed or open>` (`set_market_access_v4`), and `ACTION=seat-access OWNER=<the owner's key> TAKER_MARKETS=<ids, comma separated, or none> BLOCKED=<yes or no>` (`set_seat_access_v4`; markets 8 and up cannot be listed). A seat's lists are sealed: keep your own record of who you listed.
- Insurance: `ACTION=fund-insurance AMOUNT=<whole USDC>` (step 18), and after a market's insurance spend has been reviewed and the fund topped up, `ACTION=insurance-spent MARKET=<id>`, which zeroes it and clears its capped mark (`clear_insurance_spent_v4`, 08 3.1).
- The house maker's budget: `ACTION=shared-budget SEAT=<seat> SHOW_CAP=<atoms>` (step 19).
- The maker vault, which stays uncreated at launch: with bit 6 (`vault`) open and the exchange not paused, `ACTION=vault-init CAP_TOTAL=<atoms> CAP_HOLDER=<atoms> MIN_DEPOSIT=<atoms> FLOOR=<atoms> EPOCH_SECONDS=<seconds> IMPAIR_GRACE=<seconds> MARK_AGE=<seconds>` (`vault_init_v4`) creates it closed. Every figure is typed; none has a default. `MIN_DEPOSIT` and `FLOOR` are at least 1, each cap at most 1,099,511,627,776 (2^40), an epoch 3,600 to 604,800 s, a mark age 1 to 120 s and a grace from twice the mark age to 604,800 s (`docs/next-layout/04-vault.md` R18). It is refused while the gate is closed, the exchange is paused or a vault exists. `ACTION=vault-mode MODE=<closed or allowlist>` (`vault_set_mode_v4`) sets its door, which never opens to everyone, and `ACTION=vault-bot BOT=<public key or none>` (`vault_set_bot_v4`) names the one key that may trade the vault seat, or revokes it. `ACTION=vault-bootstrap FUNDER=<public key> FUNDER_SEAT=<its seat> BOOT_EQUITY=<atoms> BOOT_LOCKED=<shares> FUNDER_KEY=<its key file>` (`vault_bootstrap_v4`), once, moves at most 10,000,000 atoms from that seat into the vault for shares locked for ever, with `BOOT_LOCKED` at least `BOOT_EQUITY` and `BOOT_EQUITY` at least the vault's floor; the funder signs beside the admin, and its key file is read only with `APPLY=yes`. It is refused while the core switch is closed, the exchange is paused, or the vault is bootstrapped already. `ACTION=vault-allow OWNER=<public key> ALLOWED=<yes or no>` (`vault_allow_v4`) lets a holder request deposits while the door is an allowlist, or takes that away, leaving its shares, requests and claim. `ACTION=vault-limits` takes the seven figures of `vault-init` and writes them all (`vault_set_limits_v4`), moving no cutoff. No admin step closes an epoch: anyone may, once its cutoff has passed (`vault_close_epoch_v4`).
- A pool page or a heap: `make mainnet-pool-pages MAINNET_PROGRAM_ID=$ID PAGE=<1 to 8> TO_SLOTS=<slots> APPLY=yes` grows a page up to that many slots; `ACTION=heap MARKET=<id>` creates a market's heap and grows it a step each run after.
- A new launch market: `ACTION=create-market MARKET=<its id in the launch list> OPEN_INTEREST_CAP=<lots>` (step 24). It creates the market with the launch's settings, its feed and SOL-PERP's other limits, grows its book and tape, and sends the finalisation and the restriction to paused in one transaction, so the market never stands active. A run that stopped after the create landed is run again with the same line: it finds the market created and not finalised, grows its book and tape from where they stand and finishes it, and creates nothing again. A market already finalised is refused with nothing sent. `ACTION=market-ext MARKET=<id>` gives it the launch's funding settings for its class.
- The custody meter's cap: `ACTION=custody-cap CAP=<atoms> [STAGE=<stage>]` (`set_custody_cap_v4`, `docs/next-layout/02-money-margin-and-liquidation.md` 7.2); the stage defaults to the meter's own. A cap below what the meter books is refused (300).
- A full claim book: a record whose depositor already has a claim still adds to it and a creditable record is still credited, but a record that needs a new claim waits (`ClaimBookFull`, 380) and holds the queue behind it until an owner redeems a claim, the record becomes creditable, or the book is grown below its maximum (`ACTION=claim-book APPLY=yes`). A skip does not help, since it adds to the book too, and nothing is lost or paid twice. `ACTION=inbox-mark` keeps this from happening by marking for credit only what the book has room for, so mark with that command and one mark at a time; the bot alerts at 75 percent occupancy. `CLOSE=yes` with `ACTION=claim-book` is a decommissioning step: it is refused unless the book is empty, the route closed, intake closed and every deposit marked, decided, swept and acknowledged.
- A stuck deposit record: while the inbox route is open, a record bound for credit that waits on its depositor or on a seat is moved to its depositor's claim by anyone (`inbox_claim_v4`, `docs/next-layout/03-deposits.md` 5.8); no admin step is needed, since the inbox crediting bot of step 25 sends the claim once a credit stops at such a record (5.9). With the route closed (cursor mode 0), `ACTION=inbox-skip DEPOSITOR=<the record's depositor>` (`inbox_skip_v4`, 5.5; the dry run prints what a skip does and refuses while the route is open, and the send needs `SKIP_CONFIRMED=yes` beside `APPLY=yes`) moves a record that waits on its depositor alone to its depositor's claim, booked in the meter, so nothing is forfeit; a record that waits on the cap or on a free seat, one the cap would stop, and anything else, is refused (303).
- The loss settings, before bit 12: `ACTION=loss-settings PROFIT_WAIT=<seconds, at most 604,800> DEAD_AFTER=<3,600 to 604,800 seconds>` (`set_loss_settings_v4`, `docs/next-layout/08-loss-bounds.md` 2.1); it prints the stored figures beside the new ones, and the program refuses figures outside the bounds (312). A change of `PROFIT_WAIT` also changes the waits already running: each withdrawal adds the stored figure to the last settling time, so a longer figure holds profit that was about to leave and a shorter one, never below 3,600, releases it sooner. `DEAD_AFTER` must leave an hour inside a full session of every listed stock or metal market: at most 19,800 s while a stock market is listed (a 23,400 s session), 79,200 s with metals alone (82,800 s). Every close is recorded and a closed session is never silent, so a dead feed on such a market can be wound down only between `DEAD_AFTER` after an open and the close; above the cap, never. The admin tool refuses a larger figure, and refuses to create a stock or metal market while one is stored; the program checks only 3,600 to 604,800 s, having no calendar. Anyone but the admin may start a wind-down after twice `DEAD_AFTER`, at the last mark (file 05 7.9), and the same session limits that path: it reaches crypto and index markets after twice `DEAD_AFTER` of silence, a metal market when twice `DEAD_AFTER` is at most 79,200, and a stock market only when `DEAD_AFTER` is at most 9,900; above that a stock market is wound down by the admin alone. If such a feed dies while a larger figure is stored, store one within the cap before the next open; the start is possible `DEAD_AFTER` after that open, and the old figure can be stored again once the market is wound down. Before deploying an earlier build, both of these must hold, since an earlier build reads either as `RiskPageCorrupt`: bit 12 is closed and no risk row carries `owing` (byte 77, file 08 2.5; each lapses once its market has acted for 15 minutes, and a closed market's stands until 15 minutes after its open), and bit 15 is closed and no risk page holds a stamp in bytes 18 to 22 (`wideAt` of the SDK's `decodeRiskPage`, file 08 4.2). Closing a bit clears nothing: an `owing` mark lapses on its own, but no instruction clears a page stamp, so once any page has been stamped under bit 15 no earlier build can be deployed over that state.
- The session key: `ACTION=session-authority AUTHORITY=<public key>` (`set_session_authority_v4`) names the key that opens and closes stock and metal sessions beside the admin; the session bot runs with it as infra's `sessions` workload. An unscheduled closure, or a market the admin closes by hand and wants kept closed, goes in the bot's override file (`SESSIONS_OVERRIDE_FILE`, read at its start and whenever it changes; `ops/session-override.ts`): no new image is needed, and the bot never reopens a market held there. A scheduled close is sent 30 seconds ahead of its time, so that it lands while the mark is still no older than the market's `max_price_age` and the market keeps a frozen mark. The program records every close, whatever the mark. A close that landed with no frozen mark (the mark too old, zero or not healthy at the close) is an ALERT line, said once: its holders' withdrawals are refused until its feed publishes again, at the open at the latest, and their legs count at their edge. A close refused with `SessionTransitionInvalid` means the market is closed already; any other refusal is said and sent again every round.
- The deposit inbox on Solana: `ACTION=inbox-setup SWEEP_TO=<the USDC token account sweeps pay> MIN_DEPOSIT=<atoms>` (`init_inbox`) and `ACTION=inbox OPEN=<yes or no> MIN_DEPOSIT=<atoms>` (`configure_inbox`) are signed on Solana, the first by the program's upgrade authority, the multisig, and the second by the inbox admin the first names, the same multisig, so the command never sends them: it prints the instructions for the multisig to build and sign, and once they land, reads the inbox back. The marks and the sweeps are printed for the multisig the same way: `ACTION=inbox-mark [TO_SEQ=<seq>]` (`ack_inbox`) reads each pending depositor's view, the custody meter and the seats at finalized commitment and marks it 1, bound for credit, where the view is usable and the credit would go through now (within the custody cap with the records ahead of it, a seat held, or the seat minimum met with a seat free), and 2, refundable, otherwise, each line naming what a credit would wait on (`docs/next-layout/03-deposits.md` 4.4), and `ACTION=inbox-sweep` (`sweep_inbox`) pays the records bound for credit to the sweep owner, no further than the cursor has decided at finalized commitment (03 4.5). The admin key sends the other two: `ACTION=inbox-sweep-seen` (`acknowledge_sweep_v4`) records in the rollup the sweeps the inbox shows, once their tokens are in custody, and `ACTION=inbox-mode MODE=<1 or 0>` (`set_inbox_mode_v4`) opens the route, the rollup reading the inbox, or closes it. A refund anyone may pay, so the admin key only pays its fee on Solana: `ACTION=inbox-refund SEQ=<seq> TO=<token account>` (`refund_deposit`, `docs/next-layout/03-deposits.md` 4.6) pays a record marked refundable to `TO` instead of the depositor's associated token account, refusing first a record that is not refundable and an account that is not an initialised, unfrozen token account of the inbox's mint owned by the record's depositor with no delegate; it reads the record back as refunded.
- A market whose feed has stopped for good: `ACTION=wind-down MARKET=<id> PRICE=<the settlement price, in the mark's units: quote atoms a lot>` (`start_wind_down_v4`, `docs/next-layout/05-markets-risk-funding-and-sessions.md` 7.9). It needs bit 14 (`wind_down`) and `DEAD_AFTER` set (`ACTION=loss-settings`), and the program refuses it until the feed has published nothing for `DEAD_AFTER` seconds and its last mark is older than the market's `maxPriceAge` (314). This command signs as the admin. Anyone else may send the start without it once the feed has published nothing for twice `DEAD_AFTER`, only at the market's last mark, and not while the exchange is paused (30), so after that time the admin's chosen price is no longer assured. The dry run refuses first a market that is not a perp, has no extension or no mark, or is wound down already, a stock or metal market whose calendar has it closed now (a closed session is never silent; the program refuses the start too while the market is closed), and a price outside the market's `max_move_bps` of its last mark, naming the band; it prints, as `users are told`, the lines to publish before the start: the market, the price, how and when it was chosen; that trading on it has ended; that every position on it is closed at that price, with funding as it stood when the feed went stale and no fee; that resting orders and exits on it are cancelled; that collateral withdrawals are held for every seat until the last position is settled; and that a loss beyond a seat's money is paid by insurance and then the fee seat as far as they reach, the rest recorded as a shortfall. With bit 12 set that hold is on profit only, so principal leaves (file 08 4.2), and profit goes on waiting `PROFIT_WAIT` after the last settlement: every seat's with bit 15 closed; with bit 15 open, that of the seats that traded while the market's group waited, the settled ones among them, and every seat's while a shortfall or a debt mark is recorded and for the same time after. Pick the price from where the asset trades elsewhere, and publish those lines before `APPLY=yes`. The start and every settlement run while the exchange is paused, as a withdrawal does: pausing the exchange does not hold a wind-down back, and anyone may settle a seat at once (a liquidation runs while the exchange is paused too, on this build; it is refused only on a paused market, such as the wound-down one, and on the earlier build). **It cannot be undone**: the market stays paused and wound down for good, and nothing trades it again. Anyone may then settle each seat (`settle_wound_down_range_v4`); the keeper does so over its run of the table, one range a pass, and its health file's `settleSeatsLeft` for the market counts the seats it has still to settle. The read-back gives the price, the short lots not yet settled, the market's risk row with its `wound_down` flag and mark (the settlement price), and, where the rollup serves the ledger, the seats still holding a position or an order there.

### What each refusal means

The command prints the program's error by name and number; a refused census call is sent again one seat at a time, so it names the seat it stops on.

| Code | Name | What to do |
| --- | --- | --- |
| 6280 | `MigrationNotPaused` | Pause: `make mainnet-pause MAINNET_PROGRAM_ID=$ID PAUSED=yes APPLY=yes`, then run step 11 again. While frozen the pause cannot change, so this is seen only at the freeze. |
| 6281 | `MigrationStepOrder` | A step was sent before one it needs, or after the census ended. Run step 11 again: the command follows the record. |
| 6282 | `MigrationIncomplete` | The switch found a step missing. Run step 11 again, then step 12. |
| 6283 | `MigrationSeatUnconvertible` | The census stops on the seat named. This cannot occur on a ledger the current layout's instructions wrote (section 9.6 of the contract says why, and tests check it). Abort, keep the output, and do not switch. |
| 6284 | `MigrationTriggersLive` | The census found a take profit or stop loss: run step 11 again, which clears every perp market first. If the record shows every perp cleared and it persists, abort and do not switch. |
| 6285 | `MigrationSumMismatch` | The books, the statistics, the census or the meter disagree, and nothing heals it while frozen. Abort (the exchange is then on the current layout, paused); check the mark and unpause as after any pause; let the market trade until a fill republishes its open interest; then start again from step 8. If it persists after that, do not switch. |
| 6286 | `MigrationCustodyShort` | Custody holds less than the seats are owed. Abort and do not switch. |
| 6287 | `MigrationHeapShort` | At the switch: a perp market's heap holds fewer than two entries a seat; run step 11 again, which grows it. The freeze no longer returns it: a ledger of any size is taken. |
| 6288 | `MigrationReserveShort` | A pool page is short of its reserve: run step 11 again. |
| 6289 | `MigrationLedgerBusy` | A shortfall sweep is still under way: nothing was written. While paused no new sweep starts and one under way runs to its end, so start the keeper (`make k3s-deploy` in the infra repository), let it run one full pass, remove it again, and run step 11 again. |
| 6290 | `MigrationMarketMismatch` | The accounts named disagree with the exchange or the record: nothing was written. At the freeze the ledger must be finished at its capacity; otherwise run the dry run to see where the move stands, and step 11 again. |
| 6291 | `MigrationCapBelowBooked` | CAP is below what the census found: run again with CAP at least the booked figure it printed. |
| 6292 | `MigrationCountRange` | `COUNT_SEATS` is outside 1 to 1,024; the command refuses it before sending. |
| 6293 | `MigrationInboxMoved` | The stored cursor is not the one the meter step writes for the inbox as it stands (the ring lapped since the meter step); the command writes it again and switches. Run step 12 again with CAP if it stopped. Deposits made during the window do not cause it. |
| 6101 | `NotAdmin` | The key is not the exchange's admin; the command checks this before sending. |
| 6175 | `LayoutNotActive` | A step on the wrong layout: run the dry run to see where the exchange stands. |

**A step the rollup itself refuses with `InvalidAccountData` in the Magic program.** Someone sent lamports on Solana to the address the step was about to create, which the rollup will not create over and nothing inside it can clear (file 03 5.8 of `docs/next-layout`). Abort (step 13): no money is lost, but the exchange stays paused until the cleanup and the unpause. The move tool reads every address the move creates, on Solana and in the rollup, the permission of each sealed account included, before it asks for the pause or sends the freeze, and stops naming any that holds lamports or data; so this needs lamports sent after that read. A create step refused before the clearing leaves every take profit and stop loss in place. The meter step, the one create after the clearing, is read again just before it is sent; lamports sent between that read and the step itself still leave the take profits and stop losses already dropped at step 11 dropped.

## Running the crank or the keeper from the image

The server of step 9 runs them for you. The image is for a crank, keeper, session bot (`sessions`, which needs the session key mounted as `<network>-session.json`) or the deposit inbox's crediting bot (`inbox-credit`, with its key mounted as `<network>-inbox-credit.json`; step 25 of the move) somewhere else, on any container host: a second, independent crank on another provider is the usual case.

```sh
make image-amd64 IMAGE_TAG=$(git rev-parse --short=12 HEAD)    # or image-arm64
docker save noirwire-orderbook:<tag>-amd64 | ssh <host> docker load
```

Each key file must be owned by the user id the container runs as (`--user`, below) and have mode 0400 or 0600, and must be a regular file, not a symbolic link. The entrypoint refuses to start otherwise, and so does the process: a key mounted as root or as the host user is refused even at 0600, so `chown` it (and `chmod 0400`) on the host before mounting.

On the host, with the files mounted from a folder only that container's user can read:

```sh
docker run -d --name crank --init --restart unless-stopped --read-only \
  --user 10001:10001 \
  -e MAINNET_PROGRAM_ID=<program id> \
  -e ROLLUP_URL=<rollup address> \
  -e VALIDATOR=<validator> \
  -v /srv/noirwire/mainnet-crank.json:/keys/mainnet-crank.json:ro \
  -v /srv/noirwire/mainnet-deployment.json:/config/mainnet-deployment.json:ro \
  -v /srv/noirwire/mainnet-rpc-url:/config/mainnet-rpc-url:ro \
  -v /srv/noirwire/noirwire_orderbook.so:/program/noirwire_orderbook.so:ro \
  noirwire-orderbook:<tag>-amd64 crank
```

The keeper is the same with `keeper`, its own key file, and one more thing: it writes the places of its order keys next to its key, so `/keys` is a folder that user can write, and the key file is mounted into it read-only:

```sh
  -v /srv/noirwire/keeper-state:/keys \
  -v /srv/noirwire/mainnet-keeper.json:/keys/mainnet-keeper.json:ro \
```

Keep that folder across restarts: without it the keeper starts its search for its order keys from index 0, and treats every earlier key as cooling for 90 seconds, so its pool grows for that long.

The base image is pinned by digest in the Dockerfile (`NODE_DIGEST`), so a build that will hold mainnet keys never takes a base nobody looked at. `make image-digest` prints the digest the tag names now; to take a newer base, read what changed, put the new digest in the Dockerfile and rebuild.

What is in the image: the client, the operator scripts and Node 26. What is not: any key, any `.env` file, anything under `target/`, any deployment description, any program build, any RPC address. `.dockerignore` is an allow list, and the Dockerfile copies only the client's and the scripts' sources.

### Environment

| Setting                          | Default in the image                    | Meaning                                                                                                              |
| -------------------------------- | --------------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `MAINNET_PROGRAM_ID`             | none, required                          | The program id it works for. The process refuses to send to mainnet without it                                       |
| `ROLLUP_URL`                     | none, required                          | The private rollup's address                                                                                         |
| `VALIDATOR`                      | none, required                          | The public key of the validator that runs that rollup                                                                |
| `SOLANA_URL`                     | read from `SOLANA_URL_FILE`             | The Solana RPC address. Set it only if you cannot mount the file; it then sits in the container's environment         |
| `SOLANA_URL_FILE`                | `/config/mainnet-rpc-url`               | The private RPC file: one line, the address. Never echoed                                                            |
| `KEYS_DIR`                       | `/keys`                                 | Holds the process's key as `<NETWORK>-crank.json`, `<NETWORK>-keeper.json`, `<NETWORK>-session.json` or `<NETWORK>-inbox-credit.json`. The process stops if it is missing, so a new key is never made |
| `DEPLOYMENT`                     | `/config/mainnet-deployment.json`       | The description `make mainnet-setup` wrote. Required                                                                 |
| `BUILT_PROGRAM`                  | `/program/noirwire_orderbook.so`        | The build from `make check-mainnet`. The process sends only when the program on mainnet is that file, byte for byte  |
| `NETWORK`, `PROFILE`             | `mainnet`, `mainnet`                    | Name the key files and the settings. Leave them                                                                      |
| `GENESIS`                        | mainnet's genesis hash                  | The process stops if the chain it reaches has another genesis                                                        |
| `PUBLIC_SOLANA_URL`              | `https://api.mainnet-beta.solana.com`   | The public RPC the deployment names; never your private one                                                          |
| `CUSTODY`, `EXCHANGE_FLOAT_LAMPORTS` | `public`, `200000000`               | The launch's own values. Leave them                                                                                  |
| `PROGRAM_ID`, `PRIVATE_URL`, `DEPOSIT_URL` | the program id, `ROLLUP_URL`, `ROLLUP_URL` | Set only to name something else                                                                                |
| `CRANK_EVERY_MS`, `CRANK_GIVE_UP`, `CRANK_DEADLINE` | 200; 6; 15 | Crank: the safety tick, the most milliseconds between rounds when no account changes (a round also runs on every change, so this costs no reads; `CRANK_EVERY`, whole seconds, still works and is overridden by `CRANK_EVERY_MS`; drop an old `200`), seconds one source may fail before it exits, seconds a round may take |
| `ROLLUP_WS_URL`                  | derived from the rollup URL             | Crank and keeper: the rollup's websocket, which they hold their accounts from. Unset, the websocket address is derived from the rollup's http address (the same host, port plus one where one is given); set it when the rollup serves its websocket elsewhere. A socket that does not work shows as a fault line and a failed round or sweep, and the process reads by hand meanwhile |
| `CRANK_PHASE_SEED`               | empty                                   | Crank: text mixed with its key to set how long (0 to 49 ms) it waits after a change before its round; give two cranks that share a key different ones so the one with the shorter wait sends and the other finds the mark moved |
| `KEEPER_STATUS_PORT`, `KEEPER_STATUS_ID`, `KEEPER_STATUS_SECRET`, `KEEPER_STATUS_HOST` | unset, unset, unset, `127.0.0.1` | Keeper: with a port set, answers a service's signed `GET ?nonce=` request with its last sweep's status over HTTP. The id is the keeper's name as the asker lists it, the secret is 32 or more characters shared with the asker (never put it in a file in the repository), the host `0.0.0.0` for another container to reach it |
| `RELEASE_EVERY_MS`, `RELEASE_RANGE` | 600000, 2048                         | Keeper: milliseconds between release sweeps, and seats per `release_empty_seats` call. The sweep bound itself is read from the exchange |
| `KEEPER_EVERY`, `KEEPER_GIVE_UP`, `KEEPER_STALE_GIVE_UP`, `KEEPER_DEADLINE` | 1, 6, 1800, 180 | Keeper: seconds between sweeps (the sends; its reads of the exchange, markets and feeds come from memory), failed sweeps before it exits, seconds a market may read stale, seconds a sweep may take |
| `KEEPER_SHARD`                   | unset (one keeper, the whole table)     | Keeper, next layout: `<index>/<keepers>`, index from 0. Splits the account-wide liquidation sweep between keepers by equal runs of trader seats; only index 0 sends the reconcile and the covers. Each keeper runs with its own `KEYS_DIR`, so its own key and seat (see "Moving the exchange to the next layout", step 15) |
| `HEALTHCHECK_URL`                | unset                                   | A dead-man's switch: a plain GET after each good round or sweep, none while an `ALERT` stands (healthy, not only alive). Treat the address as a secret |
| `KEEPER_HEARTBEAT_FILE`          | unset                                   | Keeper: an absolute path. After each sweep that sends the ping above it writes the time in Unix milliseconds there (atomically, mode 0644), for a service on the same host to gate its readiness on. A failed write is logged once and never stops a sweep |
| `CRANK_HEALTH_FILE`, `KEEPER_HEALTH_FILE`, `SESSIONS_HEALTH_FILE`, `INBOX_CREDIT_HEALTH_FILE` | unset | An absolute path each bot writes its health to after every round or sweep (`ops/bot-health.ts`): each duty's last success and failure, each market's figures, and `rollupFees`, its fee payer on the rollup (`lamports` as last read, `spentLamports` since it started, `spentLastHourLamports` and `alerting`); the crank adds each source's outcome, failing rounds and retry (`sources`), and each market's failed funding updates (`fundingFailures`); the keeper adds `signerLamports`, its signer's balance on the rollup, `lastPassSeconds`, how long its last pass took, and on a wound-down market `settleSeatsLeft`, the seats of its run it has still to settle; the inbox crediting bot adds `inbox`: `waiting`, `oldestWaitingSeconds` on the rollup clock, `waitingOn`, `markWaitSeconds` (the oldest record with no mark, on the rollup clock), `occupancy` (the ring's unreleased records, `next_seq - 1 - released`), `refundFailing` (the oldest record whose refund keeps failing: its sequence number, depositor, seconds and error), `creditsSent`, `claimsMade`, `refundsSent`, `failures` and `alerting`, beside its duties `read`, `credit`, `claim` and `refund` |
| `ROLLUP_SPEND_ALERT_PER_HOUR`    | unset                                   | Every bot: lamports an hour its fee payer may spend on the rollup before an `ALERT` (unset, any spend alerts). A fall of the balance across rounds that sent only calls meant to be free alerts whatever the setting. The alert stands while either holds over the last hour, holds back the ping, and ends with a `RECOVERED` line ("Incident checklist") |
| `INBOX_CREDIT_EVERY`, `INBOX_CREDIT_ALERT_AFTER`, `INBOX_MARK_ALERT_AFTER`, `INBOX_CREDIT_DEADLINE` | 2, 300, 21600, 60 | Inbox crediting bot: seconds between rounds (a round whose send landed is followed at once); seconds a record the bot has read marked may wait to be decided, and the refund of one record may keep failing, before an `ALERT` that names what it waits on or the refund's error; seconds the oldest record may wait for its mark on the rollup clock before an `ALERT` (the mark is the multisig's, so until then it is only a health figure); seconds a round may take (a refund on Solana waits for its confirmation). Ring occupancy alerts at 64, where the sweep policy sweeps |
| `SESSIONS_OVERRIDE_FILE`         | unset                                   | Session bot: an absolute path to the override file, read at its start and whenever it changes: unscheduled closures by schedule, and markets the admin closed by hand, held closed until taken out (`ops/session-override.ts`) |

The image runs as `node` (uid 1000); any user works if it can read the mounted files and, for the keeper, write `/keys`. Run it with `--init`: without an init process the container ignores `docker stop` for ten seconds. A process that gives up exits non-zero, so the host's restart policy (and an alert on restarts) is what keeps it running. The entrypoint exits 64 for a wrong command and 78 for anything missing, each with a message that says what to mount or set, and starts nothing.

## What is not part of this launch

- **SOL/USDC spot.** The launch profile creates SOL-PERP only, and no other asset until it has run. Spot has no market on this exchange, no maker quoting it, no access lists for it and no caps sized for it; nothing in this page covers it. Its own launch is a separate decision after this one has run.
- **A hedge venue.** The maker stays close to flat by skewing its quotes, its position limit, short quote expiries and its loss limits. There is none at launch.
- **A way out for users that this repository runs for them.** `make mainnet-exit` and the round trip use the owner's own key, so they work for the house maker's seat and any seat whose key this machine holds. No tool of an operator can exit a retail user's seat, and none of the exchange's keys can. The market is kept small for that reason.
- **Sealed custody**, a second market, and the mainnet smoke (`MAINNET_SMOKE=yes`), which trades on the public tape.
- **The program's final lock.** The upgrade authority is a multisig, not none, until the program has run.
