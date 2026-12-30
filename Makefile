# Everything this repository does goes through here.
#
#   make install        install the JavaScript dependencies (program, client and tests)
#   make build          compile the test networks' program and its interface file
#   make build-mainnet  compile the program mainnet deploys, and its interface file,
#                       under target/mainnet/<id>; DECLARED_ID=<id> builds it to
#                       declare that program id instead of the repository's own
#   make check-mainnet  build that, then prove neither has an instruction that
#                       writes a price or exists only on a test network, and both
#                       declare that id
#   make test           build, then run the tests against a fresh local network
#   make test-audit     the same, then the security audit's tests that need the network
#   make test-migration the order book's set-up, then the move to the next layout through
#                       the admin's steps alone (tests/v4/migration.ts)
#   make test-migration-8192 the same move on a ledger first grown to 8,192 seats, with
#                       the compute of every step measured at that size
#   make test-wire     the same, then what one transaction can carry on the local network
#   make probe-create   the same, then what the rollup does when a trader is opened at a
#                       view address that already holds lamports, sent on the base chain
#                       or inside the rollup; the outcome is written under target/probes
#   make probe-squat    the order book's set-up, then what a transfer of lamports does to a
#                       view's permission address and to an open view; written under
#                       target/probes
#   make probe-balance-claim the order book's set-up, then a wallet seated through a deposit
#                       key whose own token balance a stranger delegates to a validator nobody
#                       runs, and an owner's balance a stranger delegates between its
#                       undelegation and its withdrawal on Solana; written under target/probes
#   make test-v4       the same, then the next layout: a second market with a
#                       five-decimal price, valued across both markets through risk rows,
#                       and markets bound to price accounts of five and three decimals
#   make test-keeper-pass the next layout's story up to the bots, then every free seat
#                       of the 2,048-seat table taken at twelve positions and one keeper's
#                       account-wide liquidation pass over it measured; about 25 minutes
#   make test-upgrade   an in-place upgrade from the build mainnet runs (UPGRADE_FROM=<its
#                       .so>): a story on that build, the exchange and both markets
#                       paused, this build deployed over it and every account compared,
#                       the market and the USDC guard rebound to MagicBlock's oracle as
#                       the mainnet targets do it, trading resumed, then the access
#                       lists' audit
#   make test-upgrade-rollback the build mainnet runs (UPGRADE_FROM=<its .so>) set up and
#                       traded on, this build deployed over it on the current layout and
#                       the saved build deployed back, this build again with the move to
#                       the next layout aborted at its decide step and closed, the saved
#                       build back again, then the whole move; the saved build refuses
#                       every call while frozen and after the switch
#   make stress         every stress scenario over SEEDS seeds (200), one row each with its worst seed
#   make unit           run the tests that need no network
#   make up             start the local network in the background, wait until it is ready
#   make down           stop a network started with `make up`
#   make check          format, lint and type checks, as CI runs them
#   make check-engine   the engine crate alone: format, lints and every test
#   make gate           everything that needs no network, in one command
#   make format         fix formatting
#   make audit          check the Rust dependencies against known advisories
#   make lean           build the Lean model and its proofs, check every proof uses only
#                       Lean's standard axioms and every theorem the README cites exists,
#                       then run the engine against the model on random order streams and
#                       the margin functions on random seats, and the slot pool on random
#                       operation sequences, and the funding rate rule on random
#                       settings and skews (needs Lean and lake)
#   make mutants-<module>
#                       mutation testing of one engine module against its tests: pool,
#                       liquidation, loss, isolated, sizing, vault, inbox, overflow,
#                       orders, exits, margin, wind_down or funding (needs cargo-mutants)
#   make coverage-<module>
#                       line and region coverage of the same module by the same tests;
#                       coverage-pool also runs the Lean comparison (needs cargo-llvm-cov)
#   make sdk           build the client and pack it into its one release file
#   make mcp            build the client, then the MCP server for AI agents (devnet only)
#   make image-amd64    build the operator image (crank and keeper, docs/LAUNCH.md) for
#   make image-arm64    linux/amd64 or linux/arm64 and load it into the local Docker as
#                       noirwire-orderbook:local-<arch>; IMAGE=<name> and IMAGE_TAG=<tag>
#                       name it otherwise (a release is tagged with its commit). Docker
#                       with buildx builds the other architecture under emulation, slowly
#   make image-digest   print the digest the base image's tag names now (a read of the
#                       registry), to compare with the Dockerfile's pin before taking a newer one
#   make clean         remove the local network and build leftovers
#
#   make local-setup    set up an exchange, a ledger, three markets, two test mints,
#                       custody and a faucet on the running local network; prints JSON
#   make local-status   show that deployment
#   make local-smoke    trade on it as two kept traders, count and time orders
#   make local-oracle   publish every market's mark again with a fresh time, as the oracle
#                       key, every LOCAL_ORACLE_EVERY_MS (2000); keeps the marks fresh
#   make local-access   the admin's access lists on that deployment, by ACCESS=show,
#                       market (MARKET=<id> MAKERS=on|off TAKERS=on|off) or seat
#                       (SEAT_OWNER=<key> MAKER_MARKETS=<ids|none> TAKER_MARKETS=<ids|none>
#                       BLOCKED=yes|no); show prints each perp market's switches, a seat's
#                       lists are sealed and never read back
#   make local-fund     the admin mints OWNER=<key> a seat's worth of the test quote token,
#                       AMOUNT=<whole tokens>, and deposits it as collateral to that
#                       trader's open seat; stops if the seat is not open or the custody
#                       cap would be passed, and never raises the cap
#   make local-faucet   gives a network that has no faucet one: the key <network>-faucet.json
#                       (made if missing, never printed) is topped up to AMOUNT=<whole tokens>
#                       of the test quote token, minted by the admin, and named as `faucet`
#                       in the deployment description
#   make devnet-setup   the same against devnet, with keys under .keys and public custody
#   make devnet-status
#   make devnet-smoke
#
#   make rehearsal-setup   the mainnet launch on devnet, at the program id of
#                          .keys/rehearsal-program.json, once the program there is
#                          the check-mainnet build for that id: one quote token,
#                          SOL-PERP bound to MagicBlock's price, the USDC guard,
#                          funding, INSURANCE_USDC of insurance (3000 by default, 300
#                          at the least) with the caps sized from it, a
#                          keeper's seat opened and funded with KEEPER_DEPOSIT
#                          (required), and the first mark checked against
#                          the median of public exchange prices and insurance
#                          (RESUME_MARKET=yes opens the market, and only once the
#                          keeper is funded and running: start it after the run that
#                          funds it, then run setup again); prints JSON; safe to
#                          repeat. The mark check needs no key.
#                          REHEARSAL_SOLANA_URL=<url> names another devnet RPC
#   make rehearsal-status
#   make rehearsal-smoke   deposit, fill, cancel and the privacy checks at the synced mark
#   make rehearsal-crank   holds every bound price account from websocket subscriptions,
#                          runs a round on each change (and at least every
#                          CRANK_EVERY_MS, 200), and sends sync_price or sync_quote for a newer one
#   make rehearsal-keeper  blind liquidation sweeps from the keeper's seat over every
#                          seat of the ledger (the exchange's seat capacity),
#                          shortfall covers, and the release of empty seats
#   make rehearsal-sessions   on the next layout, opens and closes each stock and metal
#                          market's session by ops/session-calendar-data.json, signed by
#                          the session key the admin names (set_session_authority_v4);
#                          never a crypto or index market; SESSIONS_EVERY,
#                          SESSIONS_ALERT_AFTER, SESSIONS_HEALTH_FILE
#   make rehearsal-inbox-credit   on the next layout, the deposit inbox's crediting bot:
#                          credits the records the inbox admin marked to their seats
#                          (inbox_credit_v4), moves a record that waits on its depositor
#                          to that depositor's claim (inbox_claim_v4) and refunds a record
#                          marked refundable on Solana (refund_deposit); never marks,
#                          sweeps or changes the route; INBOX_CREDIT_EVERY,
#                          INBOX_CREDIT_ALERT_AFTER, INBOX_MARK_ALERT_AFTER,
#                          INBOX_CREDIT_DEADLINE, INBOX_CREDIT_HEALTH_FILE
#   make rehearsal-drills  price incidents on purpose, each proved against RULES and
#                          undone: guard-trip, stale-price and rebind, as the smoke's
#                          traders; DRILLS=a,b picks some; never on mainnet
#   make rehearsal-faucet  local-faucet on the rehearsal, sent as its admin; no mainnet target,
#                          and ops/faucet.ts refuses a mainnet genesis itself
#   make rehearsal-access  local-access on the rehearsal, sent as its admin
#   make rehearsal-fund    local-fund on the rehearsal, sent as its admin; no mainnet target,
#                          and ops/fund.ts refuses a mainnet genesis itself
#   make rehearsal-propose-admin   the admin names the next admin, NEW_ADMIN=<public key>,
#                          with propose_admin; refuses a key that cannot sign, the current
#                          admin and the upgrade authority, and says what the nominee does
#                          next (accept_admin, signed by the nominee's own wallet;
#                          no make target signs it)
#   make rehearsal-upgrade-authority   MULTISIG=<vault address>: prints the solana command
#                          that moves the program's upgrade authority there (it sends
#                          nothing), then reads who the upgrade authority is; run it again
#                          after the command to check the move
#   make rehearsal-update-market   OPEN_INTEREST_CAP=<lots> POSITION_CAP=<lots>
#                          MAX_PRICE_AGE=<seconds>: shows the change to the launch
#                          market's caps and max price age and sends it only with
#                          APPLY=yes; it only lowers or keeps the caps, or raises them back
#                          within the launch's own figures and what insurance covers, and
#                          sets the max price age to the launch's figure only
#   make rehearsal-pause   PAUSED=yes|no: pauses or unpauses the exchange (set_paused); shows
#                          the change and sends it only with APPLY=yes; unpausing is refused,
#                          in a dry run too, unless the mark check says a resume is safe
#   make rehearsal-market-status   STATUS=paused|reduce-only|active: sets SOL-PERP's status
#                          (restrict_market, or resume_market for active); shows the change
#                          and sends it only with APPLY=yes; active is refused, in a dry run
#                          too, unless the mark check says a resume is safe. Both pausing
#                          and restricting take RUNNING_BUILD=<the program file the cluster
#                          runs> to act before an upgrade, while the deployed program is
#                          that earlier build and not this checkout's
#   make rehearsal-set-price-source   binds the launch market to MagicBlock's SOL/USD price
#                          (set_price_source_v2) and the USDC guard to its USDC/USD price
#                          (set_quote_source_v2), each only if it is not already. The market
#                          must be paused. It checks both accounts as the program does,
#                          shows their prices and ages, refuses when the first sync would
#                          fail, and sends only with APPLY=yes
#   make rehearsal-trigger-books   creates, grows and finalises the trigger book of every perp
#                          market that has no ready one (an exchange set up by an earlier build
#                          has none). The book is sealed, so each is found by simulating
#                          finalize_trigger_book as the admin, which needs the admin key in a dry
#                          run too. It shows each market's book and sends only with APPLY=yes,
#                          then reads each again and fails if any is not ready; a second run
#                          with all ready sends nothing. A perp market's book is always sized
#                          for the most seats a ledger can hold, so it needs no other step
#                          first; once the layout is active a ready book is also checked
#                          (version, capacity and exact length) by simulating a sweep on it
#   make rehearsal-layout   moves an exchange the earlier build made onto the active layout, under
#                          a pause: scans every seat of the ledger (scan_seat_layout, SCAN_SEATS
#                          to a call, 2048 by default) and, with ACTIVATE=yes, activates it
#                          (activate_layout), the point of no return. Shows where the scan
#                          stands and sends only with APPLY=yes; activation is refused unless
#                          the exchange is paused and the scan has read as many seats as the
#                          ledger holds; run again after an interruption and it resumes
#   make rehearsal-seat  the house maker's seat, by SEAT=show|open|deposit|withdraw and,
#                          for the last two, AMOUNT=<whole USDC>; the maker's key is
#                          .keys/<network>-maker.json, open needs the gate key beside it,
#                          and a deposit never mints
#   make rehearsal-exit    the way out to Solana for one seat, signed by its owner's key:
#                          KEYFILE=<the owner's key file> AMOUNT=<tokens, such as 0.25>
#                          withdraws that much of the seat's collateral into the owner's
#                          token account in the rollup, sends it on to the owner's token
#                          account on Solana, prints the Solana balance before and after
#                          and every signature, and fails unless the balance rose by what
#                          was sent. The tokens leave by the token program's shuttle, which
#                          carries exactly AMOUNT (METHOD=undelegate is refused: it left the
#                          owner's whole balance undelegated on Solana, open to a claim);
#                          FROM=rollup skips the seat's withdrawal, to finish a run whose
#                          second step failed (it also carries on a run that stopped after
#                          the balance came back to Solana, and sends nothing twice). The
#                          steps on Solana are paid in SOL: by the owner when it holds
#                          about 0.01 SOL there, else on a test network by the admin key,
#                          else the run stops before sending anything and says what to send
#   make rehearsal-round-trip   KEYFILE=<the owner's key file> [AMOUNT=<tokens, 0.01 by
#                          default, 2 at the most>]: deposits that dust into the owner's
#                          open seat, exits it as above, and fails unless the owner ends
#                          with at least what it started with on Solana; on a test network
#                          the admin key mints what the owner lacks
#   make rehearsal-balance-sweep   [OWNERS=<file, one owner's public key a line>]
#                          [APPLY=yes KEYFILE=<the paying wallet's key file>]: makes and
#                          delegates to this rollup the USDC balance of every seat owner
#                          that has none, so no stranger can delegate it elsewhere first
#                          and leave the seat with nowhere to be paid. Owners come from the
#                          ledger where the endpoint serves it and from OWNERS, both when
#                          both are there (the hosted rollup serves the ledger to nobody, so
#                          on mainnet OWNERS is the list). Prints one line an owner (ours,
#                          absent, undelegated, delegated elsewhere), the transactions and
#                          the total SOL; loads no key and sends nothing without APPLY=yes;
#                          an owner delegated elsewhere is listed as needing rescue and
#                          nothing is sent for it
#   make rehearsal-markcheck   the mark check on its own, after launch: reads and prints
#                          the market's status, the mark, the median of the public
#                          exchanges' prices, what insurance covers against the open
#                          interest cap, the upgrade authority, and the keeper's seat,
#                          funding and liveness (it watches the keeper's view for a
#                          write: give it the keeper's KEEPER_EVERY), then says plainly
#                          whether a resume is safe. It needs no admin key, sends nothing
#                          and refuses nothing. INSURANCE_HELD=<whole USDC, taken as
#                          docs/LAUNCH.md "Checking the mark before a resume" says> can
#                          only lower the insurance the cover is sized from
#   make rehearsal-keeper-deposit   KEYFILE=<a funded wallet's key file> AMOUNT=<whole USDC>
#                          [KEEPER=<the keeper's public key>] [KEEPER_KEYFILE=<a second
#                          keeper's key file>]: deposits into the keeper's seat from that
#                          wallet, which is not the admin's, so it works once the admin
#                          key is gone
#   make rehearsal-float-topup   KEYFILE=<a funded wallet's key file> AMOUNT=<SOL, 5 at the
#                          most>: tops up the exchange's float on the rollup, which pays
#                          the rent of new views and of the ledger's growth, with
#                          MagicBlock's delegated lamports transfer (SOL sent to the
#                          delegated exchange on Solana never reaches the rollup); any
#                          funded wallet, not only the admin's; fails unless the float is
#                          seen the amount higher, a reading of the float and not of the
#                          transfer, so run one top-up at a time
#   make rehearsal-owner-actions   [AMOUNT=<tokens, 0.01 by default, 2 at the most>]: with a
#                          throwaway owner key held in memory only, the gate opens its
#                          trader from the owner's signed message, the owner's signed
#                          message replaces its order keys (also from a fresh fee payer
#                          that has no account, and from a signature over the off-chain
#                          message envelope a hardware wallet makes, in either header),
#                          a replayed proof, a proof for another message, the right
#                          message with one signature byte flipped (refused by the
#                          Ed25519 check before the program runs) and an expiry too far
#                          ahead are refused, and, funded by the admin key, an order key asking for
#                          a token account that is not the owner's associated one is
#                          refused and then withdraws the collateral to the owner's token
#                          account before the owner closes the seat. One PASS or FAIL line
#                          per step with the program's error number; exits non-zero on any
#                          FAIL. On mainnet nothing is funded and AMOUNT is refused
#   make rehearsal-pool-pages   the next layout's eight pool pages: each page's free
#                          slots above its reserve (a page is sealed, so only a network
#                          whose port serves it shows them; elsewhere each reads as not
#                          readable here), and with PAGE=<1 to 8> [SLOTS=<1 to 80, 80 by
#                          default>] that page grown by grow_pool_page_v4 as the admin,
#                          paid by the exchange: simulated first, a refusal stops the run,
#                          and sent only with APPLY=yes. The keeper alerts on a page
#                          under 30% free where it can read the pages; grow it before an
#                          open the page cannot fit is refused (make local-pool-pages on
#                          the local network)
#   make rehearsal-next-layout   moves the exchange from the current layout to the next one,
#                          under a pause: freeze_v4, every take profit and stop loss dropped,
#                          then every account the next layout reads created and sized, every
#                          seat counted, the custody meter written (CAP=<atoms>, at least
#                          what the census found; no target changes it later), each step safe to
#                          send again and resumed from the program's record. Shows where the
#                          move stands and the instruction it would send, loads no key and
#                          sends nothing without APPLY=yes; the switch needs ACTIVATE=yes as
#                          well and is the point of no return; ABORT=yes with APPLY=yes gives
#                          back the current layout, still paused, before it, and after it
#                          CLOSE=yes with APPLY=yes closes every account the move created,
#                          its rent back to the exchange. A census call
#                          that is refused is narrowed to the one seat it stops on.
#                          COUNT_SEATS=<1 to 1024>. Runbook: docs/LAUNCH.md
#   make next-layout-preflight RPC=<rollup endpoint> [SOLANA_RPC=<Solana endpoint>]
#                          [PROGRAM_ID=<id>]   reads whether the move can start on that
#                          exchange: layout word, pause, seat capacity, seats in use where
#                          the endpoint serves the sealed ledger, perp markets and their
#                          heaps, and with SOLANA_RPC where the deposit cursor starts. The
#                          same check the move's run makes before it asks for the pause.
#                          Loads no key and sends nothing; fails when the freeze would be
#                          refused
#   make rehearse-facts RPC=<rollup endpoint> [SOLANA_RPC=<Solana endpoint>]
#                          [PROGRAM_ID=<id>] [OUT=<file>]   records the public facts of
#                          that exchange the move's rehearsal is built from: layout word,
#                          pause, seat capacity, seats in use where the endpoint serves the
#                          sealed ledger, every market's settings and mark, the exchange's
#                          settings, every account's size and lamports and the program's
#                          hash, as JSON in OUT (target/rehearsal/facts.json). Loads no
#                          key, refuses a setting that names a key file, sends nothing
#   make rehearse-migration [FACTS=<file>] [SEED=<n>] [SEATS=<n>]   the move rehearsed on
#                          the local network alone: a clone of the exchange FACTS describes
#                          (tests/fixtures/rehearsal-facts.json), SEATS seats (256) in every
#                          state SEED (1) draws, a long and a short on each other perp
#                          market, an abort part way through the move, then the whole move
#                          by the move tool's own step loop, every account and every seat's money checked to
#                          the atom; each step's calls, time and lamports in REPORT
#                          (target/rehearsal/report.json). Refuses any other network.
#                          Guide: docs/REHEARSAL.md
#   make rehearsal-next-admin   the admin's steps once the next layout is active, one a
#                          run, by ACTION: features, update-market, market-status,
#                          create-market, heap, market-ext, custody-cap, inbox-skip,
#                          sizing, loss-settings, insurance-spent, session-authority,
#                          market-access, seat-access, fund-insurance, shared-budget,
#                          vault-init, vault-mode, vault-bot, vault-allow, vault-limits,
#                          vault-bootstrap (APPLY=yes also takes FUNDER_KEY=<the funder's
#                          key file>),
#                          inbox-setup, inbox, inbox-mark, inbox-sweep, inbox-sweep-seen,
#                          inbox-mode, inbox-refund, wind-down. ACTION=help prints one line on each,
#                          claim-book and legacy-claims among them,
#                          its settings and who signs it, and reads nothing. A step signed
#                          on Solana by the inbox admin or the upgrade authority is printed
#                          for that key to sign. Shows the instruction, loads no key and
#                          sends nothing without APPLY=yes; with it, simulates first and a
#                          refusal stops the run. Runbook: docs/LAUNCH.md
#   make mainnet-setup, mainnet-status, mainnet-smoke, mainnet-crank, mainnet-keeper,
#   make mainnet-sessions, mainnet-inbox-credit, mainnet-access, mainnet-propose-admin,
#   make mainnet-upgrade-authority,
#   make mainnet-update-market, mainnet-set-price-source, mainnet-trigger-books, mainnet-layout,
#   make mainnet-seat, mainnet-exit, mainnet-round-trip, mainnet-markcheck, mainnet-keeper-deposit,
#   make mainnet-float-topup, mainnet-pause, mainnet-market-status, mainnet-pool-pages,
#   make mainnet-next-layout, mainnet-next-admin, mainnet-balance-sweep,
#   make mainnet-owner-actions   the same twenty-seven on mainnet; refused
#                          unless MAINNET_PROGRAM_ID names the program they send to
#
#   make soak-deploy       the soak (guide: docs/SOAK.md): the build mainnet gets, made by
#                          check-mainnet for the program id of .keys/soak-program.json and
#                          deployed there on devnet, paid by .keys/soak-deployer.json through
#                          the kept buffer .keys/soak-buffer.json, .keys/soak-admin.json its
#                          upgrade authority; prints the rent it locks and the deployer's
#                          balance first, refuses below the rent plus 1 SOL, prints the
#                          program after
#   make soak-setup, soak-status, soak-smoke, soak-faucet, soak-fund, soak-access,
#   make soak-markcheck, soak-float-topup, soak-drills, soak-owner-actions, soak-pause,
#   make soak-market-status, soak-next-layout, soak-next-admin, soak-pool-pages,
#   make soak-exit         the rehearsal's targets of those names on the soak's deployment
#                          (.keys/soak-deployment.json, keys .keys/soak-<name>.json);
#                          soak-exit takes the rehearsal-exit settings for a trader's own key
#                          (KEYFILE=<the trader's key file> AMOUNT=<tokens>, FROM=rollup to
#                          skip the seat's withdrawal), and makes the trader's token account
#                          in the rollup when it has none before it sends the balance on
#   make soak-bots         BOTS=<some of crank keeper sessions inbox-credit, the crank and
#                          the keeper by default> in the background on the soak, each with
#                          its own key, and its pid, log and health file under target/soak;
#                          a bot still running is left alone
#   make soak-down         stops what soak-bots started, by the pids it recorded; BOTS=<some>
#   make soak-sim          prints the command that points the sim's house maker and takers
#                          at the soak, to run in the sim's repository (SIM_REPO)
#                          No soak target makes a key: each refuses a missing one with the
#                          solana-keygen line that makes it, and each that sends or starts a
#                          bot refuses unless SOAK_SOLANA_URL answers with devnet's genesis
#
# The local network is a Solana validator, a private rollup and its query
# filter:  client -> query filter (6699) -> rollup (7799) -> Solana (8899).
# Everything it writes lives under .localnet, which git ignores.

# The flags sit in SHELL and not only in .SHELLFLAGS, which the make macOS ships
# (3.81) ignores: there every recipe line would otherwise run without them.
SHELL := /bin/bash -euo pipefail
.SHELLFLAGS := -c
.DEFAULT_GOAL := help

# The Anchor version this program is built with, the same as the anchor-lang
# crate. Where avm has it installed it is used directly, whatever version avm
# currently points at. Any other version is refused, not quietly used.
ANCHOR_VERSION := 1.2.1
AVM_ANCHOR := $(HOME)/.avm/bin/anchor-$(ANCHOR_VERSION)
ANCHOR ?= $(if $(wildcard $(AVM_ANCHOR)),$(AVM_ANCHOR),anchor)
SBPF_ARCH := v3
TOOLS_VERSION := v1.57

LOCALNET := .localnet
PROGRAM_ID := $(shell sed -n 's/^noirwire_orderbook = "\(.*\)"/\1/p' Anchor.toml)
PROGRAM_SO := target/deploy/noirwire_orderbook.so
IDL := target/idl/noirwire_orderbook.json
IDL_SOURCES := $(shell find programs/noirwire-orderbook/src crates/engine/src -name '*.rs') \
	Cargo.toml Cargo.lock programs/noirwire-orderbook/Cargo.toml crates/engine/Cargo.toml
ADMIN_KEY := $(LOCALNET)/admin.json
STACK_LOG := $(LOCALNET)/stack.log
STACK_PID := $(LOCALNET)/stack.pid
STACK_READY := MagicBlock stack is ready
LOCAL_VALIDATOR := mAGicPQYBMvcYveUZA5F5UNNwyHvfYh5xkLS2Fr1mev
TESTS := tests/orderbook.test.ts
UNIT_TESTS := tests/instructions.test.ts tests/orderKeys.test.ts tests/client.test.ts tests/viewFeed.test.ts tests/ops.test.ts tests/mcp.test.ts tests/seats.test.ts tests/triggers.test.ts tests/layout-ops.test.ts tests/next-layout-ops.test.ts tests/local-oracle.test.ts tests/rebind-setup.test.ts tests/wireTransaction.test.ts tests/bots.test.ts
UNIT_TESTS += tests/rehearsal.test.ts
UNIT_TESTS += tests/inbox-bot.test.ts
UNIT_TESTS += tests/wind-down.test.ts
UNIT_TESTS += tests/next-layout-held.test.ts
UNIT_TESTS += tests/claim-book-budget.test.ts
UNIT_TESTS += tests/sdk-abi.test.ts
UNIT_TESTS += tests/rollup-balance-signers.test.ts
UNIT_TESTS += tests/balance-sweep.test.ts
MOCHA := NODE_OPTIONS=--no-experimental-strip-types npx ts-mocha -p ./tsconfig.json
RUN := node_modules/.bin/ts-node -P tsconfig.json
# lsof exits non-zero when any one of the ports is free, so its output is what counts.
PORTS := lsof -nP -iTCP:8899 -iTCP:7799 -iTCP:6699 -sTCP:LISTEN 2>/dev/null || true

# The validator's accounts database is 100 MiB by default, too small for the ledger and
# the sealed trigger books, which are sized for the most seats a ledger can hold (7.17 MB
# each), so it is set to 512 MiB.
export MBV_ACCOUNTSDB__DATABASE_SIZE := 536870912

# The stack runs from inside .localnet, so its paths are relative to there.
# The program is loaded at its declared address with a throwaway key as its
# upgrade authority, so no real key is ever needed to test. STACK_ACCOUNTS is
# more `--account <address> <file>` pairs for the validator to start with.
#
# The local Solana validator has to load SBPF v3 programs, which Agave 2.3 does
# not ("Program is not deployed"). Agave 4.0 does, and still takes the older
# format the upgrade test starts from, so its folder is put first on the path.
LOCAL_SOLANA_BIN ?= $(HOME)/.local/share/solana/install/releases/4.0.3/solana-release/bin
STACK_SO = ../$(PROGRAM_SO)
STACK_ACCOUNTS =
STACK = cd $(LOCALNET) && PATH="$(LOCAL_SOLANA_BIN):$$PATH" exec npx mb-stack --reset --ledger ledger \
	--account $(LOCAL_VALIDATOR) ../tests/fixtures/local-validator-identity.json \
	$(STACK_ACCOUNTS) \
	--upgradeable-program $(PROGRAM_ID) $(STACK_SO) \
		$$(solana-keygen pubkey admin.json)

WAIT_FOR_STACK = for _ in $$(seq 1 180); do \
		grep -q "$(STACK_READY)" $(STACK_LOG) && break; \
		kill -0 $$stack 2>/dev/null || { cat $(STACK_LOG) >&2; exit 1; }; \
		sleep 1; \
	done; \
	grep -q "$(STACK_READY)" $(STACK_LOG) || { cat $(STACK_LOG) >&2; exit 1; }

.PHONY: help install build build-mainnet check-mainnet pinned-anchor local-solana fresh up down test test-audit test-migration test-migration-8192 test-upgrade-rollback next-layout-preflight test-wire probe-create test-v4 test-keeper-pass test-upgrade unit check check-engine gate format audit lean kani coverage-pool mutants-pool fuzz-pool sdk sdk-build mcp image-amd64 image-arm64 image-digest clean \
	local-setup local-status local-smoke local-access local-fund local-faucet local-oracle devnet-setup devnet-status devnet-smoke \
	rehearsal-setup rehearsal-status rehearsal-smoke rehearsal-crank rehearsal-keeper rehearsal-sessions rehearsal-inbox-credit rehearsal-drills rehearsal-access rehearsal-fund rehearsal-faucet \
	rehearsal-propose-admin rehearsal-upgrade-authority rehearsal-update-market rehearsal-set-price-source rehearsal-seat \
	rehearsal-exit rehearsal-round-trip rehearsal-markcheck rehearsal-keeper-deposit rehearsal-float-topup rehearsal-owner-actions \
	rehearsal-pause rehearsal-market-status rehearsal-trigger-books rehearsal-layout rehearsal-pool-pages \
	rehearsal-next-layout mainnet-next-layout rehearsal-next-admin mainnet-next-admin local-next-admin \
	rehearsal-balance-sweep mainnet-balance-sweep \
	mainnet-setup mainnet-status mainnet-smoke mainnet-crank mainnet-keeper mainnet-sessions mainnet-inbox-credit mainnet-access \
	mainnet-propose-admin mainnet-upgrade-authority mainnet-update-market mainnet-set-price-source mainnet-seat \
	mainnet-exit mainnet-round-trip mainnet-markcheck mainnet-keeper-deposit mainnet-float-topup mainnet-owner-actions \
	mainnet-pause mainnet-market-status mainnet-trigger-books mainnet-layout mainnet-pool-pages local-pool-pages

help:
	@grep -E '^#( |$$)' Makefile | sed -E 's/^# ?//' | sed '/^The Anchor version/,$$d'

install:
	npm ci

# The program's address is the one it declares. Its keypair is needed only
# to deploy and is not in this repository, so the build does not look for it.
#
# The program format (v3) is asked for by name: mainnet and devnet refuse to
# deploy or upgrade to an older one. The platform tools are named too, so the
# same sources give the same binary.
#
# This is the test networks' program, the one the local network and devnet
# load: the test-oracle feature adds `publish_price` and `reset_price`, so
# their markets can be bound to no price source and priced by the oracle key.
# Mainnet deploys the default build, which has neither. build-mainnet puts
# it and its interface file under target/mainnet/<id>, apart from the test
# networks' files, and check-mainnet refuses either if it has a price writer:
# by name in the interface file, and by instruction discriminator (the first
# 8 bytes of sha256("global:" || name), which Anchor dispatches on) in the
# binary itself.
#
# The build declares DECLARED_ID, the repository's own program id unless told
# another, so a rehearsal or a launch at a program id of its own gets a binary
# that declares that id with no source edited: the program's sources are
# copied under target/declared/<id>/src and the copy's declare_id! is
# rewritten. Each id builds in a cargo target folder of its own: cargo tracks
# a build by the paths of the files it read, so copies of the same sources
# at two paths would share one and the second would take the first's binary.
# The rehearsal and mainnet targets refuse to send unless the program deployed
# at their id is that build byte for byte.
TEST_NETWORK_FEATURES := test-oracle
DECLARED_ID ?= $(PROGRAM_ID)
DECLARED_SRC = $(CURDIR)/target/declared/$(DECLARED_ID)/src
DECLARED_LIB = $(DECLARED_SRC)/programs/noirwire-orderbook/src/lib.rs
MAINNET_DIR = $(CURDIR)/target/mainnet/$(DECLARED_ID)
MAINNET_SO = $(MAINNET_DIR)/noirwire_orderbook.so
MAINNET_IDL = $(MAINNET_DIR)/noirwire_orderbook.json
IN_DECLARED_SRC = cd $(DECLARED_SRC) && CARGO_TARGET_DIR=$(CURDIR)/target/declared/$(DECLARED_ID)/target

build: pinned-anchor
	$(ANCHOR) build --ignore-keys --arch $(SBPF_ARCH) --tools-version $(TOOLS_VERSION) \
		-- --features $(TEST_NETWORK_FEATURES)

# The test networks' interface file alone, which `build` also writes, rebuilt
# only when the program's sources are newer. It needs no network.
$(IDL): $(IDL_SOURCES) | pinned-anchor
	@mkdir -p $(dir $(IDL))
	$(ANCHOR) idl build -p noirwire_orderbook -o $(IDL) -- --features $(TEST_NETWORK_FEATURES)

build-mainnet: pinned-anchor
	@[[ "$(DECLARED_ID)" =~ ^[1-9A-HJ-NP-Za-km-z]{32,44}$$ ]] || { echo "DECLARED_ID '$(DECLARED_ID)' is not a program id." >&2; exit 1; }
	rm -rf $(DECLARED_SRC)
	mkdir -p $(DECLARED_SRC)/programs $(DECLARED_SRC)/crates $(DECLARED_SRC)/sdk/src/v4
	cp Cargo.toml Cargo.lock Anchor.toml rust-toolchain.toml $(DECLARED_SRC)
	cp -R programs/noirwire-orderbook $(DECLARED_SRC)/programs
	cp -R crates/engine $(DECLARED_SRC)/crates
	cp sdk/src/constants.ts $(DECLARED_SRC)/sdk/src
	cp sdk/src/v4/meter.ts sdk/src/v4/inbox.ts $(DECLARED_SRC)/sdk/src/v4
	sed -i.orig -E 's/^declare_id!\(".*"\);$$/declare_id!("$(DECLARED_ID)");/' $(DECLARED_LIB)
	grep -qx 'declare_id!("$(DECLARED_ID)");' $(DECLARED_LIB)
	$(IN_DECLARED_SRC) $(ANCHOR) build --ignore-keys --no-idl --arch $(SBPF_ARCH) --tools-version $(TOOLS_VERSION) \
		-- --sbf-out-dir $(MAINNET_DIR)
	$(IN_DECLARED_SRC) $(ANCHOR) idl build -p noirwire_orderbook -o $(MAINNET_IDL)

check-mainnet: build-mainnet $(IDL)
	@$(RUN) ops/mainnet-build.ts "$(MAINNET_IDL)" "$(MAINNET_SO)" "$(DECLARED_ID)" "$(IDL)"

pinned-anchor:
	@[ "$$($(ANCHOR) --version 2>/dev/null)" = "anchor-cli $(ANCHOR_VERSION)" ] || { \
		echo "This program builds with Anchor $(ANCHOR_VERSION) only: run 'avm install $(ANCHOR_VERSION)'." >&2; exit 1; }

local-solana:
	@[ -x "$(LOCAL_SOLANA_BIN)/solana-test-validator" ] || { \
		echo "The local network needs an Agave 4.0 validator in $(LOCAL_SOLANA_BIN): install one or set LOCAL_SOLANA_BIN." >&2; exit 1; }

$(ADMIN_KEY):
	mkdir -p $(LOCALNET)
	solana-keygen new --no-bip39-passphrase --silent --outfile $@

# A fresh network every time: state left in the rollup by an earlier run
# would disagree with a Solana ledger that was just reset.
fresh: local-solana build $(ADMIN_KEY)
	rm -rf $(LOCALNET)/ledger $(LOCALNET)/magicblock-test-storage $(LOCALNET)/deployment.json

up: fresh
	@[ -z "$$($(PORTS))" ] || { echo "A network is already running. Run 'make down'." >&2; exit 1; }
	( $(STACK) ) > $(STACK_LOG) 2>&1 & stack=$$!; echo $$stack > $(STACK_PID); \
	$(WAIT_FOR_STACK)
	@echo "Network is up. Log: $(STACK_LOG)"

down:
	@[ -f $(STACK_PID) ] && kill $$(cat $(STACK_PID)) 2>/dev/null || true
	@for _ in $$(seq 1 30); do [ -z "$$($(PORTS))" ] && break; sleep 1; done
	@rm -f $(STACK_PID)
	@[ -z "$$($(PORTS))" ] && echo "Network is down." || { echo "Ports are still held:" >&2; $(PORTS) >&2; exit 1; }

# The tests and the ops script use the built client, so the suite proves the
# very files a release packs. Node 24+ would load the .ts test file itself,
# half-loading the client as an ES module before mocha falls back to ts-node,
# so its own TypeScript loading is switched off for the run.
test: fresh unit
	( $(STACK) ) > $(STACK_LOG) 2>&1 & stack=$$!; \
	trap 'kill $$stack 2>/dev/null || true; wait $$stack 2>/dev/null || true' EXIT; \
	$(WAIT_FOR_STACK); \
	$(MOCHA) -t 600000 $(TESTS)

# The same story, then the security audit's proofs that need the network:
# custody claimed before registration, the price feed, seat probes, and a
# full book's eviction, compute and what a stranger sees.
test-audit:
	$(MAKE) test TESTS=tests/audit.test.ts

# The order book's set-up, then the move to the next layout through the admin's steps
# alone (tests/v4/migration.ts), with the float test-v4 gives the exchange: the steps
# create the next layout's accounts at the exchange's expense.
test-migration:
	STORY_EXCHANGE_FLOAT_SOL=$(V4_EXCHANGE_FLOAT_SOL) $(MAKE) test TESTS=tests/v4-migration.test.ts

# The same move on a ledger the story first grows to 8,192 seats, the size the live
# exchange holds, with the compute of every step measured there.
test-migration-8192:
	STORY_EXCHANGE_FLOAT_SOL=$(V4_EXCHANGE_FLOAT_SOL) $(MAKE) test TESTS=tests/v4-migration-8192.test.ts

# Whether the move can start on the exchange of PROGRAM_ID behind RPC, read only:
# no key is loaded and nothing is sent.
next-layout-preflight: sdk-build
	@[ -n "$(RPC)" ] || { echo "Set RPC, the rollup endpoint. Nothing was read." >&2; exit 1; }
	@RPC="$(RPC)" SOLANA_RPC="$(SOLANA_RPC)" PROGRAM_ID=$(PROGRAM_ID) $(RUN) ops/next-layout-preflight.ts

# The public facts of the exchange of PROGRAM_ID behind RPC that the move's rehearsal
# clones, read only: no key is loaded, a setting that names a key file is refused, and
# nothing is sent.
.PHONY: rehearse-facts rehearse-migration
rehearse-facts: OUT ?= target/rehearsal/facts.json
rehearse-facts: sdk-build
	@[ -n "$(RPC)" ] || { echo "Set RPC, the rollup endpoint. Nothing was read." >&2; exit 1; }
	@mkdir -p "$(dir $(OUT))"
	@RPC="$(RPC)" SOLANA_RPC="$(SOLANA_RPC)" PROGRAM_ID=$(PROGRAM_ID) OUT="$(OUT)" $(RUN) ops/rehearse-facts.ts

# The move rehearsed on a clone of the exchange FACTS describes, built and filled on a
# fresh local network: an abort drill, then the whole move (docs/REHEARSAL.md). FACTS,
# SEED, SEATS and REPORT reach the story from the command line; the plan is printed
# first, and a network other than the local one is refused there, before anything runs.
rehearse-migration: sdk-build
	@$(RUN) ops/rehearse-clone.ts
	STORY_EXCHANGE_FLOAT_SOL=$(V4_EXCHANGE_FLOAT_SOL) $(MAKE) test TESTS=tests/v4-rehearsal.test.ts

# What one transaction can carry on the local rollup and the local base chain,
# measured: bytes, account keys, writable accounts, loaded account data,
# compute and heap requests. Figures that do not move are asserted; the rest
# is printed as WIRE lines.
test-wire:
	$(MAKE) test TESTS=tests/wire-limits.test.ts

# A trader opened at a view address that was sent lamports first, on the local
# base chain and inside the rollup, beside a control sent nothing. Only the
# control is asserted; the other outcomes are recorded in
# target/probes/create-at-funded-address.json. No other target runs it.
probe-create:
	$(MAKE) test TESTS=tests/probes/create-at-funded-address.test.ts

# After the order book's set-up, what a transfer of lamports does to the permission
# address of an unopened view, to an open view, to the rollup's copy of an unopened
# address, and from a delegated wallet inside the rollup. Only the open view is
# asserted (it keeps its data and takes a write); the rest is recorded in
# target/probes/squat-paths.json. No other target runs it.
.PHONY: probe-squat
probe-squat:
	$(MAKE) test TESTS=tests/probes/squat-paths.test.ts

# After the order book's set-up, a wallet seated through a deposit key, whose own token
# balance a stranger then creates and delegates to a validator nobody runs: the SDK
# refuses the balance and neither the owner's withdrawal nor an order key's pays the
# seat. Then an owner's balance, undelegated by its owner, delegated by the stranger
# before the withdrawal on Solana, which fails. Written to target/probes/balance-claim.json.
# No other target runs it.
.PHONY: probe-balance-claim
probe-balance-claim:
	$(MAKE) test TESTS=tests/probes/balance-claim.test.ts

# The next layout on the local network: a second market whose price feed stores
# five decimals, trading beside the first, valued through risk rows; then markets
# bound to price accounts of five and three decimals, which the validator holds
# from genesis (tests/upgrade/price-fixtures.ts, written under $(V4_FIXTURES)
# just before the network starts, stamped a minute before now). The exchange's
# float is 4 SOL here: the story grows a trigger heap for every perp market and
# creates an extension, budget or record per feature, all paid by the exchange.
V4_FIXTURES := $(LOCALNET)/fixtures-v4
V4_EXCHANGE_FLOAT_SOL := 4
V4_STORY := tests/v4.test.ts
test-v4: STACK_ACCOUNTS = $$(for file in fixtures-v4/*.json; do printf -- '--account %s %s ' "$$(basename $$file .json)" "$$file"; done)
test-v4: fresh unit
	rm -rf $(V4_FIXTURES)
	$(RUN) tests/upgrade/write-price-fixtures.ts $(V4_FIXTURES) next
	( $(STACK) ) > $(STACK_LOG) 2>&1 & stack=$$!; \
	trap 'kill $$stack 2>/dev/null || true; wait $$stack 2>/dev/null || true' EXIT; \
	$(WAIT_FOR_STACK); \
	STORY_EXCHANGE_FLOAT_SOL=$(V4_EXCHANGE_FLOAT_SOL) $(MOCHA) -t 600000 $(V4_STORY)

# The next layout's story up to the bots (tests/v4-keeper-pass.test.ts), then one
# keeper's account-wide liquidation pass over a full seat table: every free seat of the
# 2,048-seat ledger taken by a new wallet at twelve positions, four in its own slots and
# eight in the pool, and the pass of one keeper, its order keys' calls in flight at
# once, timed beside the same pass split between two keepers by seat range. Its figures
# are in docs/next-layout/README.md, 5.1.
test-keeper-pass:
	$(MAKE) test-v4 V4_STORY=tests/v4-keeper-pass.test.ts

# The next layout's story up to the bots, then a seat with a leg on a closed market
# and a losing leg on an open one, liquidated by the keeper's account-wide pass
# (tests/v4-closed-leg.test.ts). Not part of any default target.
.PHONY: test-closed-leg
test-closed-leg:
	$(MAKE) test-v4 V4_STORY=tests/v4-closed-leg.test.ts

# The next layout's story up to the bots, then a stock market whose feed goes silent
# wound down at one price, every seat on it settled by anyone, cross, isolated and a
# maker with orders and an exit (tests/v4-wind-down.test.ts). Not part of any default
# target.
.PHONY: test-wind-down
test-wind-down:
	$(MAKE) test-v4 V4_STORY=tests/v4-wind-down.test.ts

# The next layout's story up to the bots, then takeovers and settlements that leave
# debts on legs that may still act, with the compute they take at twelve positions
# (tests/v4-debt-marks.test.ts). Not part of any default target.
.PHONY: test-debt-marks
test-debt-marks:
	$(MAKE) test-v4 V4_STORY=tests/v4-debt-marks.test.ts

# The next layout's story up to the bots, then an order with eight exits on a market
# with an extension and a house seat, its position claimed in the pool, against
# fifteen makers (tests/v4-fifteen-makers.test.ts). Not part of any default target.
.PHONY: test-fifteen-makers
test-fifteen-makers:
	$(MAKE) test-v4 V4_STORY=tests/v4-fifteen-makers.test.ts

# The next layout's story up to the bots, then the trigger passes over a side of the
# book that holds 1,024 orders, sixteen stops crossed at once
# (tests/v4-full-side-fires.test.ts). Not part of any default target.
.PHONY: test-full-side-fires
test-full-side-fires:
	$(MAKE) test-v4 V4_STORY=tests/v4-full-side-fires.test.ts

# The next layout's story up to the bots, the full side of the book, then the compute of
# each kind of metered work, one COMPUTE| line a measurement
# (tests/v4-compute.test.ts). Not part of any default target.
.PHONY: test-compute
test-compute:
	$(MAKE) test-v4 V4_STORY=tests/v4-compute.test.ts

# The next layout's story up to the bots, then the crediting duty over deposits from
# the base chain, with claims for keys that hold no seat
# (tests/v4-deposit-claims.test.ts). Not part of any default target.
.PHONY: test-deposit-claims
test-deposit-claims:
	$(MAKE) test-v4 V4_STORY=tests/v4-deposit-claims.test.ts

# The next layout's story up to the bots, then the deposit inbox's crediting bot
# killed and started again as it credits and around a sweep
# (tests/v4-restart.test.ts). Not part of any default target.
.PHONY: test-restart
test-restart:
	$(MAKE) test-v4 V4_STORY=tests/v4-restart.test.ts

# An in-place upgrade from the build mainnet runs. The network starts with that
# build at the program's address, the validator holding the Pyth and MagicBlock
# price accounts the test reads (tests/upgrade/price-fixtures.ts, written
# under $(UPGRADE_FIXTURES) just before the network starts, stamped just before
# now). The test sets an exchange up on it, trades, pauses the exchange and
# its markets, extends the program account and deploys this build over it with
# the local upgrade authority, compares every account, rebinds the market and
# the USDC guard to MagicBlock's oracle as the mainnet targets do, resumes,
# trades and withdraws on the state the earlier build left, and runs the
# access lists' audit on it. UPGRADE_FROM is the earlier build's test-network
# program, made by `make build` at the commit to upgrade from
# (target/deploy/noirwire_orderbook.so there).
UPGRADE_FIXTURES := $(LOCALNET)/fixtures
ifneq ($(filter test-upgrade,$(MAKECMDGOALS)),)
ifeq ($(wildcard $(UPGRADE_FROM)),)
$(error Set UPGRADE_FROM to the earlier build's program file)
endif
endif
test-upgrade: STACK_SO = $(abspath $(UPGRADE_FROM))
test-upgrade: STACK_ACCOUNTS = $$(for file in fixtures/*.json; do printf -- '--account %s %s ' "$$(basename $$file .json)" "$$file"; done)
test-upgrade: fresh unit
	rm -rf $(UPGRADE_FIXTURES)
	$(RUN) tests/upgrade/write-price-fixtures.ts $(UPGRADE_FIXTURES)
	( $(STACK) ) > $(STACK_LOG) 2>&1 & stack=$$!; \
	trap 'kill $$stack 2>/dev/null || true; wait $$stack 2>/dev/null || true' EXIT; \
	$(WAIT_FOR_STACK); \
	UPGRADE_SO=$(CURDIR)/$(PROGRAM_SO) $(MOCHA) -t 600000 tests/upgrade.test.ts

# The upgrade in stages of docs/LAUNCH.md from the build mainnet runs on the current
# layout, and the way back from every state its "Going back to the previous binary"
# names (tests/upgrade-rollback.test.ts). The network starts with that build at the
# program's address, as for test-upgrade, with no price accounts: the market is priced
# by the oracle key, so UPGRADE_FROM must be that commit's test-network build. The move
# creates the next layout's accounts at the exchange's expense, so the story gets
# test-migration's float.
ifneq ($(filter test-upgrade-rollback,$(MAKECMDGOALS)),)
ifeq ($(wildcard $(UPGRADE_FROM)),)
$(error Set UPGRADE_FROM to the earlier build's program file)
endif
endif
test-upgrade-rollback: STACK_SO = $(abspath $(UPGRADE_FROM))
test-upgrade-rollback: fresh unit
	( $(STACK) ) > $(STACK_LOG) 2>&1 & stack=$$!; \
	trap 'kill $$stack 2>/dev/null || true; wait $$stack 2>/dev/null || true' EXIT; \
	$(WAIT_FOR_STACK); \
	STORY_EXCHANGE_FLOAT_SOL=$(V4_EXCHANGE_FLOAT_SOL) UPGRADE_SO=$(CURDIR)/$(PROGRAM_SO) \
	UPGRADE_FROM_SO=$(abspath $(UPGRADE_FROM)) $(MOCHA) -t 600000 tests/upgrade-rollback.test.ts

# The client's instruction builders against the program's interface file and
# a recorded snapshot of their accounts and bytes; the client against a fake
# connection: result matching, order keys under concurrent calls, failures and
# timing; what the ops scripts decide and report; and the MCP server's units,
# account mapping and outcome wording. No network is started or needed, and
# the interface file is rebuilt first when the program's sources are newer.
unit: $(IDL) sdk-build mcp
	$(MOCHA) -t 60000 $(UNIT_TESTS)

# The engine crate is checked and tested on its own (`cargo test -p
# noirwire-orderbook-engine`); these targets cover the program and the
# TypeScript.
check: mcp
	cargo fmt -p noirwire-orderbook -- --check
	cargo clippy --locked -p noirwire-orderbook --all-targets -- -D warnings
	cargo clippy --locked -p noirwire-orderbook --all-targets --features $(TEST_NETWORK_FEATURES) -- -D warnings
	npx prettier --check .
	npx tsc --noEmit -p sdk/tsconfig.json
	npx tsc --noEmit -p mcp/tsconfig.json
	npx tsc --noEmit -p tsconfig.json

# The engine crate on its own: format, lints and every test.
check-engine:
	cargo fmt -p noirwire-orderbook-engine -- --check
	cargo clippy --locked -p noirwire-orderbook-engine --all-targets -- -D warnings
	cargo test --locked -p noirwire-orderbook-engine

# Everything that needs no network, in one command: both crates, the
# TypeScript and the unit tests. A change is not done until this passes.
gate: check-engine check unit
	cargo test --locked -p noirwire-orderbook

format:
	cargo fmt -p noirwire-orderbook
	cargo fmt -p noirwire-orderbook-engine
	cargo fmt -p noirwire-orderbook-stress
	npx prettier --write .

# Needs cargo-audit (cargo install cargo-audit --locked).
audit:
	cargo audit

LEAN_MODEL = $(abspath lean/.lake/build/bin/noirwire-model)
LEAN_MARGIN = $(abspath lean/.lake/build/bin/noirwire-margin)
LEAN_SLAB = $(abspath lean/.lake/build/bin/noirwire-slab)
LEAN_FUNDING_RATE = $(abspath lean/.lake/build/bin/noirwire-funding-rate)
LEAN_VAULT = $(abspath lean/.lake/build/bin/noirwire-vault)
LEAN_FUNDING_CLOCK = $(abspath lean/.lake/build/bin/noirwire-funding-clock)
LEAN_SHARED_FILL = $(abspath lean/.lake/build/bin/noirwire-shared-fill)
LEAN_EXIT_ROOM = $(abspath lean/.lake/build/bin/noirwire-exit-room)
LEAN_INBOX = $(abspath lean/.lake/build/bin/noirwire-inbox)
LEAN_VAULT_ACCOUNT = $(abspath lean/.lake/build/bin/noirwire-vault-account)
LEAN_MIGRATION = $(abspath lean/.lake/build/bin/noirwire-migration)
LEAN_ISOLATED = $(abspath lean/.lake/build/bin/noirwire-isolated)
LEAN_LOSS = $(abspath lean/.lake/build/bin/noirwire-loss)
LEAN_PERP = $(abspath lean/.lake/build/bin/noirwire-perp)
LEAN_EXIT_FIRE = $(abspath lean/.lake/build/bin/noirwire-exit-fire)

lean:
	cd lean && lake build
	cd lean && lake env lean Hygiene.lean
	NOIRWIRE_LEAN_MODEL=$(LEAN_MODEL) cargo test --locked -p noirwire-orderbook-engine --test lean_model -- --ignored --nocapture
	NOIRWIRE_LEAN_MARGIN=$(LEAN_MARGIN) cargo test --locked -p noirwire-orderbook-engine --test lean_margin -- --ignored --nocapture
	NOIRWIRE_LEAN_SLAB=$(LEAN_SLAB) cargo test --locked -p noirwire-orderbook-engine --test lean_slab -- --ignored --nocapture
	NOIRWIRE_LEAN_FUNDING_RATE=$(LEAN_FUNDING_RATE) cargo test --locked -p noirwire-orderbook-engine --test lean_funding_rate -- --ignored --nocapture
	NOIRWIRE_LEAN_VAULT=$(LEAN_VAULT) cargo test --locked -p noirwire-orderbook-engine --test lean_vault -- --ignored --nocapture
	NOIRWIRE_LEAN_FUNDING_CLOCK=$(LEAN_FUNDING_CLOCK) cargo test --locked -p noirwire-orderbook-engine --test lean_funding_clock -- --ignored --nocapture
	NOIRWIRE_LEAN_SHARED_FILL=$(LEAN_SHARED_FILL) cargo test --locked -p noirwire-orderbook-engine --test lean_shared_fill -- --ignored --nocapture
	NOIRWIRE_LEAN_EXIT_ROOM=$(LEAN_EXIT_ROOM) cargo test --locked -p noirwire-orderbook-engine --test lean_exit_room -- --ignored --nocapture
	NOIRWIRE_LEAN_INBOX=$(LEAN_INBOX) cargo test --locked -p noirwire-orderbook-engine --test lean_inbox -- --ignored --nocapture
	NOIRWIRE_LEAN_VAULT_ACCOUNT=$(LEAN_VAULT_ACCOUNT) cargo test --locked -p noirwire-orderbook-engine --test lean_vault_account -- --ignored --nocapture
	NOIRWIRE_LEAN_MIGRATION=$(LEAN_MIGRATION) cargo test --locked -p noirwire-orderbook-engine --test lean_migration -- --ignored --nocapture
	NOIRWIRE_LEAN_ISOLATED=$(LEAN_ISOLATED) cargo test --locked -p noirwire-orderbook-engine --test lean_isolated -- --ignored --nocapture
	NOIRWIRE_LEAN_LOSS=$(LEAN_LOSS) cargo test --locked -p noirwire-orderbook-engine --test lean_loss -- --ignored --nocapture
	NOIRWIRE_LEAN_PERP=$(LEAN_PERP) cargo test --locked -p noirwire-orderbook-engine --test lean_perp -- --ignored --nocapture
	NOIRWIRE_LEAN_EXIT_FIRE=$(LEAN_EXIT_FIRE) cargo test --locked -p noirwire-orderbook-engine --test lean_exit_fire -- --ignored --nocapture

# Bounded model checking of the slot pool: each operation keeps a sound pool of
# four slots sound, so every sequence of any length does, and arbitrary bytes
# never panic or let a claim take a live slot. Needs cargo-kani and its
# toolchain (`cargo kani setup`, once).
# Also the exit record round trip and the trigger heap order (tests/exits_kani.rs).
# Two harnesses at a time: the largest proofs take close to 4 GB each. A harness
# with a `kani::cover!` it never reaches still reports success, so the log is read
# back and the run fails unless every harness has covers and reached every one.
kani:
	@mkdir -p target
	cargo kani -p noirwire-orderbook-engine --tests -j 2 --output-format=terse 2>&1 | tee target/kani.log
	@awk '/cover properties satisfied/ { covered++; if ($$2 != $$4) short++ } /^VERIFICATION:-/ { harnesses++ } END { if (short || covered != harnesses) { print "kani: " harnesses " harnesses, " covered " with covers, " short " with a cover never reached"; exit 1 } }' target/kani.log

# Line and region coverage of the slot pool by its own tests and the Lean slab
# comparison, which needs `make lean` to have built the slab binary.
coverage-pool:
	NOIRWIRE_LEAN_SLAB=$(LEAN_SLAB) cargo llvm-cov --locked -p noirwire-orderbook-engine --test pool --test lean_slab --summary-only -- --include-ignored | grep -E 'Filename|^pool.rs'

# Mutation testing of the slot pool against its own tests. A missed mutant is
# a change to pool.rs that no test notices. Results land in target/mutants.out.
mutants-pool:
	cargo mutants -p noirwire-orderbook-engine --file crates/engine/src/pool.rs --output target --cap-lints true -- --test pool

# Fuzzing of the slot pool against a model, on nightly: `make fuzz-pool
# FUZZ_SECONDS=300`. Needs cargo-fuzz.
FUZZ_SECONDS ?= 60
fuzz-pool:
	cd crates/engine && cargo +nightly fuzz run pool -- -max_total_time=$(FUZZ_SECONDS)

# Fuzzing of the account-wide liquidation pass, the loss rules, isolated margin, the
# sizing and cutoff arithmetic, the deposit inbox and the vault's share model, on
# nightly, one target per call: `make fuzz-loss FUZZ_SECONDS=300`. Needs cargo-fuzz.
.PHONY: fuzz-liquidation-accounts fuzz-loss fuzz-isolated fuzz-arithmetic fuzz-inbox fuzz-vault
fuzz-liquidation-accounts:
	cd crates/engine && cargo +nightly fuzz run liquidation_accounts -- -max_total_time=$(FUZZ_SECONDS)
fuzz-loss:
	cd crates/engine && cargo +nightly fuzz run loss -- -max_total_time=$(FUZZ_SECONDS)
fuzz-isolated:
	cd crates/engine && cargo +nightly fuzz run isolated -- -max_total_time=$(FUZZ_SECONDS)
fuzz-arithmetic:
	cd crates/engine && cargo +nightly fuzz run arithmetic -- -max_total_time=$(FUZZ_SECONDS)
fuzz-inbox:
	cd crates/engine && cargo +nightly fuzz run inbox -- -max_total_time=$(FUZZ_SECONDS)
fuzz-vault:
	cd crates/engine && cargo +nightly fuzz run vault -- -max_total_time=$(FUZZ_SECONDS)

# Fuzzing of orders of every class against random books under the uniform fill bound,
# and of exits set, replaced, cancelled, listed, fired and given back with their seats,
# and of wind-downs from their start to the last seat settled, on nightly:
# `make fuzz-orders FUZZ_SECONDS=300`. Needs cargo-fuzz.
.PHONY: fuzz-orders fuzz-exits fuzz-wind-down
fuzz-orders:
	cd crates/engine && cargo +nightly fuzz run orders -- -max_total_time=$(FUZZ_SECONDS)
fuzz-exits:
	cd crates/engine && cargo +nightly fuzz run exits -- -max_total_time=$(FUZZ_SECONDS)
fuzz-wind-down:
	cd crates/engine && cargo +nightly fuzz run wind_down -- -max_total_time=$(FUZZ_SECONDS)

# Seeded stress runs of the launch settings through the engine's own calls
# (crates/stress): calm, crashes at the price bound, a feed gap, a crowd on one side,
# a funding squeeze and a drain of the house budget, each with its worst seed.
.PHONY: stress check-stress
stress: SEEDS ?= 200
stress:
	cargo run --locked --release -p noirwire-orderbook-stress -- all $(SEEDS)

# The stress crate on its own: format, lints and its scenario tests.
check-stress:
	cargo fmt -p noirwire-orderbook-stress -- --check
	cargo clippy --locked -p noirwire-orderbook-stress --all-targets -- -D warnings
	cargo test --locked -p noirwire-orderbook-stress

# Mutation testing and coverage of the newer engine modules, each against the
# tests that cover it: `make mutants-<module>` and `make coverage-<module>`. A
# module is its own source file unless FILES_<module> names several. Mutation
# results land in target/mutants.out. Needs cargo-mutants and cargo-llvm-cov.
ENGINE_MODULES := liquidation loss isolated sizing vault inbox overflow orders exits margin wind_down funding
FILES_vault := vault vault_account
FILES_funding := funding funding_clock funding_rate
TESTS_liquidation := liquidation_accounts liquidate_accounts_calls liquidation_range liquidation_rows
TESTS_loss := loss shortfall_range
TESTS_isolated := isolated
TESTS_sizing := sizing
TESTS_vault := vault vault_account vault_round_trip rounding_sinks
TESTS_inbox := inbox
TESTS_overflow := overflow
TESTS_orders := exchange_rules shared_orders shared_fill shared_budget_total full_book stale_fills venue_rules spot_rules perp_rules open_interest claims rounding_sinks properties differential
TESTS_exits := exits trigger_heap trigger_heap_orderings
TESTS_margin := perp_rules margin_scenarios closed_valuation frozen_withdrawals bucket_isolation isolated liquidation_rounding reconcile_sweep shared_budget_total properties
TESTS_wind_down := wind_down wind_down_edges
TESTS_funding := funding_rate funding_clock funding_bounds funding_conservation funding_carry_identity rounding_sinks perp_rules
module_files = $(or $(FILES_$(1)),$(1))
module_tests = $(addprefix --test ,$(TESTS_$(1)))
MUTANTS_TARGETS := $(addprefix mutants-,$(ENGINE_MODULES))
COVERAGE_TARGETS := $(addprefix coverage-,$(ENGINE_MODULES))
.PHONY: $(MUTANTS_TARGETS) $(COVERAGE_TARGETS)
$(MUTANTS_TARGETS): mutants-%:
	cargo mutants -p noirwire-orderbook-engine $(foreach file,$(call module_files,$*),--file crates/engine/src/$(file).rs) --output target --cap-lints true -- $(call module_tests,$*)
$(COVERAGE_TARGETS): coverage-%:
	cargo llvm-cov --locked -p noirwire-orderbook-engine $(call module_tests,$*) --summary-only | grep -E -e Filename $(foreach file,$(call module_files,$*),-e '^$(file)\.rs')

sdk-build:
	npm run build --workspace sdk

# The client, built to sdk/dist and packed the way a release is consumed:
# a .tgz that an app's package.json points at by URL. Only the current
# version's file is kept.
sdk: sdk-build
	rm -f sdk/*.tgz
	cd sdk && npm pack --pack-destination .

# The MCP server, built to mcp/dist. Run it with `node mcp/dist/index.js`.
mcp: sdk-build
	npm run build --workspace mcp

# The operator image: the crank and the keeper, built from the Dockerfile at the
# repository root and the allow list in .dockerignore, so only the sources the
# build reads go in, never a key, a description or a build under target/. One
# target per architecture, each loaded into the local Docker under its own tag.
IMAGE ?= noirwire-orderbook
IMAGE_TAG ?= local
image-amd64 image-arm64: image-%:
	docker buildx build --platform linux/$* --load --tag $(IMAGE):$(IMAGE_TAG)-$* .

# The Dockerfile pins its base image by digest. This prints the digest the tag
# names now, read from the registry and changing nothing, to compare with the
# pin and to take a newer base on purpose.
image-digest:
	docker buildx imagetools inspect node:$$(sed -n 's/^ARG NODE_VERSION=//p' Dockerfile)-bookworm-slim | sed -n 's/^Digest: */ARG NODE_DIGEST=/p'

# A deployment is operated by ops/network.ts and proven by ops/smoke.ts.
# Both are told the network through these variables (ops/deployment.ts reads
# them) and check the genesis hash and the rollup's identity before they send
# anything. GENESIS is required: a network's genesis hash, or local for the
# local validator, whose genesis is new with each reset and which must not be
# a public cluster. Only NETWORK=mainnet runs on mainnet's genesis, and the
# mainnet profile runs on mainnet, the rehearsal and the soak only. On the local network the keys are the
# throwaway ones under .localnet; on devnet they live under .keys, which git
# ignores, and <network>-admin.json is put there by hand.
#
# CUSTODY is how a network's tokens are registered: sealed (nobody reads the
# custody balance) or public (anyone reads each token's total in custody, and
# so every deposit and withdrawal; SECURITY.md says what that shows). It is
# recorded with each token and cannot be changed afterwards.
#
# DEPOSIT_URL is where token registration, deposits and withdrawals are sent.
# A private endpoint, the local query filter and the hosted one alike, refuses
# a transaction of this program that names a private token balance
# (spike/devnet/README.md has what was measured). With sealed custody it is
# therefore the rollup's own port, which only the local network has. Devnet
# has the private endpoint only, so its custody is public.
LOCAL_CUSTODY ?= sealed
DEVNET_CUSTODY ?= public
OPS := $(RUN) ops/network.ts
LOCAL := NETWORK=localnet KEYS_DIR=$(LOCALNET) \
	SOLANA_URL=http://127.0.0.1:8899 \
	PUBLIC_SOLANA_URL=http://127.0.0.1:8899 \
	GENESIS=local \
	ROLLUP_URL=http://127.0.0.1:7799 \
	PRIVATE_URL=http://127.0.0.1:6699 \
	DEPOSIT_URL=http://127.0.0.1:7799 \
	CUSTODY=$(LOCAL_CUSTODY) \
	VALIDATOR=$(LOCAL_VALIDATOR) \
	EXCHANGE_FLOAT_LAMPORTS=200000000 \
	DEPLOYMENT=$(LOCALNET)/deployment.json
DEVNET := NETWORK=devnet KEYS_DIR=.keys \
	SOLANA_URL=https://api.devnet.solana.com \
	PUBLIC_SOLANA_URL=https://api.devnet.solana.com \
	GENESIS=EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG \
	ROLLUP_URL=https://devnet-tee.magicblock.app \
	PRIVATE_URL=https://devnet-tee.magicblock.app \
	DEPOSIT_URL=https://devnet-tee.magicblock.app \
	CUSTODY=$(DEVNET_CUSTODY) \
	VALIDATOR=MTEWGuqxUpYZGFJQcp8tLN7x5v9BSeoFHYWQQ3n3xzo \
	EXCHANGE_FLOAT_LAMPORTS=200000000 \
	DEPLOYMENT=.keys/devnet-deployment.json

local-setup local-status: local-%: $(ADMIN_KEY) sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(OPS) $*

devnet-setup devnet-status: devnet-%: sdk-build
	@$(DEVNET) $(OPS) $*

# Two kept traders, a price, a fill, who can read what, a cancel, and the
# requests and time an order takes with its result pushed and polled for,
# against the deployment `setup` described.
local-smoke: sdk-build
	@$(LOCAL) $(RUN) ops/smoke.ts

devnet-smoke: sdk-build
	@$(DEVNET) $(RUN) ops/smoke.ts

# The admin's access lists (ops/access.ts), by ACCESS=show|market|seat and the
# variables ops/access.ts names; a value it does not take is refused.
local-access: $(ADMIN_KEY) sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(RUN) ops/access.ts

# Funds a trader's seat with the test quote token (ops/fund.ts), by OWNER=<key>
# and AMOUNT=<whole tokens>. The seat is the trader's own, opened through the
# gate before this runs.
local-fund: $(ADMIN_KEY) sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(RUN) ops/fund.ts

# The next layout's pool pages (ops/pool-pages.ts): each page's free slots
# above its reserve, and with PAGE=<1 to 8> [SLOTS=<1 to 80>] [APPLY=yes] that
# page grown by grow_pool_page_v4 as the admin.
local-pool-pages: $(ADMIN_KEY) sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(RUN) ops/pool-pages.ts

# The admin's steps on the next layout once it is active (ops/next-admin.ts),
# by ACTION (ACTION=help lists every action and its variables); a dry run unless
# APPLY=yes.
local-next-admin: $(ADMIN_KEY) sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(RUN) ops/next-admin.ts

# Gives the deployment a faucet (ops/faucet.ts), by AMOUNT=<whole tokens>.
local-faucet: $(ADMIN_KEY) sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(RUN) ops/faucet.ts

# Publishes every market's mark again with a fresh time, as the oracle key
# (ops/local-oracle.ts), every LOCAL_ORACLE_EVERY_MS (2000), so the test
# profile's marks never go stale. It sets no price and refuses an unset mark.
local-oracle: sdk-build
	@[ -n "$$($(PORTS))" ] || { echo "The local network is not running. Run 'make up'." >&2; exit 1; }
	@$(LOCAL) $(RUN) ops/local-oracle.ts

# The mainnet launch, by the mainnet profile (PROFILE=mainnet, ops/network.ts),
# and the processes that keep it running: the crank and the liquidation
# keeper. Each runs against a program deployed at the id of its program key,
# and refuses to send unless that program is, byte for byte, the build
# `make check-mainnet DECLARED_ID=<that id>` made under target/mainnet/<id>;
# PROGRAM_ID and BUILT_PROGRAM tell the scripts, and nothing in the
# repository changes with them.
#
# The rehearsal runs it on devnet at a fresh program id, with its own
# description, so the devnet deployment is left alone. Its admin is
# .keys/rehearsal-admin.json, the program's upgrade authority. QUOTE_MINT
# names the quote token; left out, setup makes a test mint of USDC's decimals
# under .keys and the admin mints from it.
#
# The mainnet targets take the same tools to mainnet with real USDC, whose
# mint the scripts check, and refuse to run unless MAINNET_PROGRAM_ID names the
# program id of .keys/mainnet-program.json, and without MAINNET_ROLLUP_URL and
# MAINNET_VALIDATOR, the endpoint and identity of the rollup the exchange is
# delegated to, which are chosen at launch; on mainnet the scripts also stop
# unless that rollup serves mainnet's USDC mint. The market stays reduce-only
# while the admin is the program's upgrade authority.
#
# Variables the steps read, for setup: RESUME_MARKET=yes, which opens the
# market on the launch's runs only; INSURANCE_USDC, the whole USDC the launch
# funds as insurance (3000 by default, never under 300), from which the open
# interest cap and the position cap are sized (a launch at 500 opens with
# about a sixth of the default's caps), the same for every target of the
# launch: once setup has funded insurance, the deployment records the amount
# and a different INSURANCE_USDC is refused; and KEEPER_DEPOSIT (whole quote
# tokens). KEEPER_DEPOSIT is required, the same for every run of the launch (resume
# included): setup records the keeper's seat opening and its deposit like
# insurance, never signs with the keeper's order keys (a running keeper replaces
# them with every sweep). KEEPER_DEPOSIT is the total the keeper's seat is given:
# raised, the next run deposits the difference (once, under its own pending
# record), and a lower figure than the one recorded is refused. Once the admin
# key is gone, make mainnet-keeper-deposit tops the seat up from any funded
# wallet. INSURANCE_USDC has no default on mainnet. INSURANCE_FIRST_SEND=yes,
# on the first run only, where the rollup does not serve custody and nothing
# records an insurance send. MULTISIG_IS_A_KEY=yes lets upgrade-authority take
# an address on the curve. EXIT_SENT=landed:<id> or lost:<id> answers an exit's
# seat withdrawal whose outcome is unknown (exits are recorded under .keys; the
# round trip needs about 0.03 SOL, the exit 0.01). INSURANCE_HELD (whole USDC,
# taken as docs/LAUNCH.md "Checking the mark before a resume" says) can only lower
# the insurance the resume check and the mark check size the cover from. The run
# that resumes the market (RESUME_MARKET=yes, or
# RESTORE=resume) first watches the keeper's view for a write, for as long as a
# running keeper can go between two (KEEPER_EVERY plus a minute of backoff plus
# 30 seconds, so give it the keeper's KEEPER_EVERY), and refuses unless the seat
# is funded and the keeper is running; INSURANCE_SENT, FUNDING_SENT,
# KEEPER_SEAT_SENT or KEEPER_DEPOSIT_SENT, landed:<id> or lost:<id> naming the
# record a run left pending (the run that stops prints the id), or
# INSURANCE_SENT=held:<atoms> when public custody already holds the insurance
# and it was not sent; SEATS_PER_DAY, the launch's figure by default, at most
# 4294967295 (a local network keeps the client's default); and
# RESTORE=seatsPerDay, quoteSource or resume. Once the market has opened, setup
# leaves the seats a day, the USDC guard and the market's status as it finds
# them, since the admin may have changed them during an incident, and says
# which differ; RESTORE names the one of them a run writes back, resume after
# the same mark check as at launch. MAINNET_SMOKE=yes for the smoke on
# mainnet; CRANK_EVERY_MS (the safety tick: the most milliseconds between rounds
# when no account changes, 200; whole seconds in
# CRANK_EVERY still work), CRANK_GIVE_UP (seconds one source may fail),
# CRANK_PHASE_SEED (text that sets how long, under 50 ms, the crank
# waits after a change; differ it between two cranks that share a key) and
# CRANK_DEADLINE (seconds a round may take, 15) for the crank; ROLLUP_WS_URL
# (the rollup's websocket the crank and the keeper hold their accounts from;
# unset, derived from the rollup's http address) for both;
# KEEPER_EVERY, KEEPER_GIVE_UP, KEEPER_STALE_GIVE_UP, KEEPER_DEADLINE (seconds a
# sweep may take, 180) and KEEPER_RANGE (seats one liquidation call looks at,
# 256) for the keeper, which sweeps the exchange's whole seat capacity and
# sends release_empty_seats over it every RELEASE_EVERY_MS (600000) in calls
# of RELEASE_RANGE seats (2048);
# HEALTHCHECK_URL (optional) for both: after each good round or sweep they send
# a plain GET to it, for a dead-man's switch outside the server; none is sent
# while an ALERT stands (the keeper's margin alert or an unclosed position, the
# crank's confidence incident), so the switch means healthy, not only alive; a
# ping that fails is logged and dropped;
# KEEPER_HEARTBEAT_FILE (optional, an absolute path) for the keeper: after each
# sweep that sends that ping it writes the time in Unix milliseconds to the
# file (atomically, mode 0644), for a service on the same host to gate its
# readiness on; a write that fails is logged once and dropped;
# KEEPER_STATUS_PORT (optional) for the keeper: it answers a service's signed
# GET ?nonce= request with its last sweep's status over HTTP, as
# KEEPER_STATUS_ID, signed with KEEPER_STATUS_SECRET (32 or more characters),
# on KEEPER_STATUS_HOST (default 127.0.0.1);
# on the next layout, CRANK_REOPEN_GRACE (seconds after a market opens in which
# a price incident there is said and not counted, 1800) for the crank;
# KEEPER_PASS_SECONDS (seconds the liquidation step of a pass may take, two
# thirds of its deadline; past it the next pass resumes at the market and seat
# it stopped at), KEEPER_SCAN_SEATS (seats one reconcile_scan_v4 reads, 2048)
# and KEEPER_FLOAT_FLOOR_LAMPORTS (optional: an ALERT while the exchange's
# float on the rollup is under it) for the keeper; KEEPER_SHARD (optional,
# <index>/<keepers>, index from 0) splits the next layout's account-wide sweep
# between keepers by equal runs of seats, each keeper with its own KEYS_DIR and
# so its own key and seat, and only index 0 sends the reconcile and the covers; CRANK_HEALTH_FILE,
# KEEPER_HEALTH_FILE and SESSIONS_HEALTH_FILE (optional, a path) for each bot's
# health as JSON (ops/bot-health.ts); the arithmetic behind each default is in
# docs/next-layout/README.md, 5.1;
# ROLLUP_SPEND_ALERT_PER_HOUR (optional, lamports) for the crank, the keeper, the
# session bot and the inbox crediting bot: each reads its fee payer's balance on
# the rollup each round (the crank every 5 s) and alerts when it falls at all
# across rounds that sent only calls meant to be free, and when it falls by more
# than this in the last hour (unset, by anything), since they skip preflight there
# and send every round on the rollup charging nothing;
# DRILLS for the drills, which have no mainnet target and refuse a mainnet
# genesis in ops/drills.ts as well. Stop the crank before the guard-trip and
# stale-price drills: a guard or mark it syncs makes their checks skips, and a
# skip that leaves a drill unproven fails the run.
#
# The mark check before resume_market compares the first mark with the median
# of Coinbase, Kraken and Bitstamp's public SOL/USD prices, which need no key.
#
# REHEARSAL_SOLANA_URL is the rehearsal's Solana RPC, devnet's public one by
# default. It is a variable because that endpoint rate-limits a launch: point
# it at another devnet RPC when a run is refused for that.
#
# The mainnet targets send through the RPC in .keys/mainnet-rpc-url when that
# file exists (git ignores it), else MAINNET_SOLANA_URL, else the public one,
# which rate-limits a launch. A paid RPC's URL carries its API key, so the
# recipe never echoes it, and the deployment description, which the market
# data service serves to anyone, names PUBLIC_SOLANA_URL instead: the public
# RPC of the same network.
REHEARSAL_PROGRAM_KEY := .keys/rehearsal-program.json
MAINNET_PROGRAM_KEY := .keys/mainnet-program.json
REHEARSAL_SOLANA_URL ?= https://api.devnet.solana.com
MAINNET_RPC_URL_FILE := .keys/mainnet-rpc-url
MAINNET_PUBLIC_SOLANA_URL := https://api.mainnet-beta.solana.com
MAINNET_SOLANA_URL_ARG = SOLANA_URL="$$( [ -f $(MAINNET_RPC_URL_FILE) ] && cat $(MAINNET_RPC_URL_FILE) || printf %s "$${MAINNET_SOLANA_URL:-$(MAINNET_PUBLIC_SOLANA_URL)}" )"
REHEARSAL := NETWORK=rehearsal PROFILE=mainnet KEYS_DIR=.keys \
	SOLANA_URL=$(REHEARSAL_SOLANA_URL) \
	PUBLIC_SOLANA_URL=https://api.devnet.solana.com \
	GENESIS=EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG \
	ROLLUP_URL=https://devnet-tee.magicblock.app \
	PRIVATE_URL=https://devnet-tee.magicblock.app \
	DEPOSIT_URL=https://devnet-tee.magicblock.app \
	CUSTODY=public \
	VALIDATOR=MTEWGuqxUpYZGFJQcp8tLN7x5v9BSeoFHYWQQ3n3xzo \
	EXCHANGE_FLOAT_LAMPORTS=200000000 \
	DEPLOYMENT=.keys/rehearsal-deployment.json
ON_MAINNET := NETWORK=mainnet PROFILE=mainnet KEYS_DIR=.keys \
	PUBLIC_SOLANA_URL=$(MAINNET_PUBLIC_SOLANA_URL) \
	GENESIS=5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d \
	ROLLUP_URL=$(MAINNET_ROLLUP_URL) \
	PRIVATE_URL=$(MAINNET_ROLLUP_URL) \
	DEPOSIT_URL=$(MAINNET_ROLLUP_URL) \
	CUSTODY=public \
	VALIDATOR=$(MAINNET_VALIDATOR) \
	EXCHANGE_FLOAT_LAMPORTS=200000000 \
	DEPLOYMENT=.keys/mainnet-deployment.json \
	QUOTE_MINT=EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v
TOOL_setup := $(OPS) setup
TOOL_status := $(OPS) status
TOOL_smoke := $(RUN) ops/smoke.ts
TOOL_crank := $(RUN) ops/crank.ts
TOOL_keeper := $(RUN) ops/keeper.ts
TOOL_sessions := $(RUN) ops/sessions.ts
TOOL_inbox-credit := $(RUN) ops/inbox-credit.ts
TOOL_drills := $(RUN) ops/drills.ts
TOOL_access := $(RUN) ops/access.ts
TOOL_fund := $(RUN) ops/fund.ts
TOOL_faucet := $(RUN) ops/faucet.ts
TOOL_propose-admin := $(RUN) ops/propose-admin.ts
TOOL_upgrade-authority := $(RUN) ops/upgrade-authority.ts
TOOL_update-market := $(RUN) ops/update-market.ts
TOOL_set-price-source := $(RUN) ops/set-price-source.ts
TOOL_trigger-books := $(RUN) ops/trigger-books.ts
TOOL_layout := $(RUN) ops/layout.ts
TOOL_seat := $(RUN) ops/seat.ts
TOOL_exit := $(RUN) ops/exit.ts
TOOL_round-trip := $(RUN) ops/round-trip.ts
TOOL_markcheck := $(RUN) ops/markcheck.ts
TOOL_keeper-deposit := $(RUN) ops/keeper-deposit.ts
TOOL_float-topup := $(RUN) ops/float-topup.ts
TOOL_owner-actions := $(RUN) ops/owner-actions.ts
TOOL_pause := $(RUN) ops/pause.ts
TOOL_market-status := $(RUN) ops/market-status.ts
TOOL_pool-pages := $(RUN) ops/pool-pages.ts
TOOL_next-layout := $(RUN) ops/next-layout.ts
TOOL_next-admin := $(RUN) ops/next-admin.ts
TOOL_balance-sweep := $(RUN) ops/balance-sweep.ts
# The program id is the program key's public key. A key that is missing stops
# the target here: an empty PROGRAM_ID would mean the client's own id.
PROGRAM_KEY_ID = [ -f $(1) ] || { echo "$(1) is missing: its public key is the program id. Nothing was sent." >&2; exit 1; }; \
	id=$$(solana-keygen pubkey $(1))
DEPLOYED_AS = PROGRAM_ID=$$id BUILT_PROGRAM=$(CURDIR)/target/mainnet/$$id/noirwire_orderbook.so

rehearsal-setup rehearsal-status rehearsal-smoke rehearsal-crank rehearsal-keeper rehearsal-sessions rehearsal-inbox-credit rehearsal-drills rehearsal-access rehearsal-fund rehearsal-faucet \
	rehearsal-propose-admin rehearsal-upgrade-authority rehearsal-update-market rehearsal-set-price-source rehearsal-seat \
	rehearsal-exit rehearsal-round-trip rehearsal-markcheck rehearsal-keeper-deposit rehearsal-float-topup rehearsal-owner-actions \
	rehearsal-pause rehearsal-market-status rehearsal-trigger-books rehearsal-layout rehearsal-pool-pages \
	rehearsal-next-layout rehearsal-next-admin rehearsal-balance-sweep: rehearsal-%: sdk-build
	@$(call PROGRAM_KEY_ID,$(REHEARSAL_PROGRAM_KEY)); \
	$(REHEARSAL) $(DEPLOYED_AS) $(TOOL_$*)

mainnet-setup mainnet-status mainnet-smoke mainnet-crank mainnet-keeper mainnet-sessions mainnet-inbox-credit mainnet-access \
	mainnet-propose-admin mainnet-upgrade-authority mainnet-update-market mainnet-set-price-source mainnet-seat \
	mainnet-exit mainnet-round-trip mainnet-markcheck mainnet-keeper-deposit mainnet-float-topup mainnet-owner-actions \
	mainnet-pause mainnet-market-status mainnet-trigger-books mainnet-layout mainnet-pool-pages \
	mainnet-next-layout mainnet-next-admin mainnet-balance-sweep: mainnet-%: sdk-build
	@[ -n "$(MAINNET_ROLLUP_URL)" ] && [ -n "$(MAINNET_VALIDATOR)" ] || { echo "Set MAINNET_ROLLUP_URL and MAINNET_VALIDATOR. Nothing was sent." >&2; exit 1; }
	@$(call PROGRAM_KEY_ID,$(MAINNET_PROGRAM_KEY)); \
	[ "$(MAINNET_PROGRAM_ID)" = "$$id" ] || { echo "This sends to mainnet, to the program $$id: run it with MAINNET_PROGRAM_ID=$$id. Nothing was sent." >&2; exit 1; }; \
	$(ON_MAINNET) $(MAINNET_SOLANA_URL_ARG) MAINNET_PROGRAM_ID=$$id $(DEPLOYED_AS) $(TOOL_$*)

# The soak (docs/SOAK.md): the build mainnet gets, run on devnet for days at a program
# id of its own with every bot. It is the rehearsal's profile under the network name
# soak, so the scripts keep its keys, description and records as .keys/soak-<name>,
# apart from every other deployment's. SOAK names only what differs from the
# rehearsal's settings: of two settings of one name on a command line, the later is
# the one a process gets. SOAK_SOLANA_URL is its Solana RPC, devnet's public one by
# default.
#
# No soak target makes a key. Each needs the program key and the keys its script would
# otherwise make (SOAK_KEYS_<target>), and refuses, naming the solana-keygen line for
# each, while one is missing. Each that sends, or starts a bot, then refuses unless
# SOAK_SOLANA_URL answers with devnet's genesis. The bots keep their pid, log and health
# file under SOAK_RUN.
SOAK_SOLANA_URL ?= https://api.devnet.solana.com
DEVNET_GENESIS := EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG
SOAK_KEY = .keys/soak-$(1).json
SOAK_PROGRAM_KEY := $(call SOAK_KEY,program)
SOAK_ADMIN_KEY := $(call SOAK_KEY,admin)
SOAK_DEPLOYER_KEY := $(call SOAK_KEY,deployer)
SOAK_BUFFER_KEY := $(call SOAK_KEY,buffer)
SOAK_DEPLOYMENT := .keys/soak-deployment.json
SOAK_RUN := target/soak
SIM_REPO ?= ../sim-noirwire
SOAK := $(REHEARSAL) NETWORK=soak SOLANA_URL=$(SOAK_SOLANA_URL) DEPLOYMENT=$(SOAK_DEPLOYMENT)
SOAK_KEYS_deploy := admin deployer buffer
SOAK_KEYS_setup := admin gate oracle keeper mint-USDC
SOAK_KEYS_smoke := smoke-a smoke-b
SOAK_KEYS_faucet := faucet
SOAK_KEYS_crank := crank
SOAK_KEYS_keeper := keeper
SOAK_KEYS_sessions := session
SOAK_KEYS_inbox-credit := inbox-credit
SOAK_HAS_KEYS = missing=; \
	for path in $(foreach role,program $(1),$(call SOAK_KEY,$(role))); do [ -f $$path ] || missing="$$missing $$path"; done; \
	for path in $$missing; do \
		echo "$$path is missing: make it with solana-keygen new -o $$path (no soak target makes a key)." >&2; \
	done; \
	[ -z "$$missing" ] || { echo "Nothing was sent." >&2; exit 1; }
SOAK_ON_DEVNET = genesis=$$(solana genesis-hash --url "$(SOAK_SOLANA_URL)" 2>/dev/null || true); \
	[ "$$genesis" = "$(DEVNET_GENESIS)" ] || { \
		echo "The soak runs on devnet only: SOAK_SOLANA_URL answers with genesis '$$genesis', not devnet's $(DEVNET_GENESIS). Nothing was sent." >&2; \
		exit 1; }
SOAK_READY = $(call SOAK_HAS_KEYS,$(1)); $(SOAK_ON_DEVNET)

# The rehearsal's tools, each on the soak's deployment.
soak-setup soak-status soak-smoke soak-faucet soak-fund soak-access soak-markcheck soak-float-topup \
	soak-drills soak-owner-actions soak-pause soak-market-status soak-next-layout soak-next-admin \
	soak-pool-pages soak-exit: soak-%: sdk-build
	@$(call SOAK_READY,$(SOAK_KEYS_$*)); \
	$(call PROGRAM_KEY_ID,$(SOAK_PROGRAM_KEY)); \
	$(SOAK) $(DEPLOYED_AS) $(TOOL_$*)

# docs/LAUNCH.md step 6 at the soak's program id. The build comes first, on a line of
# its own, so a dry run (make -n) never goes past it. Then the rent of the program's
# data (the file and a 45-byte header) and the deployer's balance are printed, with
# what an earlier upload left in the kept buffer, which a rerun resumes from; below
# the rent plus 1 SOL nothing is sent. The buffer's SOL returns to the deployer as the
# deploy ends. Last, the program as devnet shows it: its id, authority and data length.
soak-deploy:
	@$(call SOAK_READY,$(SOAK_KEYS_deploy))
	$(MAKE) check-mainnet DECLARED_ID=$$(solana-keygen pubkey $(SOAK_PROGRAM_KEY))
	@$(call PROGRAM_KEY_ID,$(SOAK_PROGRAM_KEY)); \
	on_devnet() { solana "$$@" --url "$(SOAK_SOLANA_URL)"; }; \
	sol() { awk -v lamports="$$1" 'BEGIN { printf "%.9f SOL", lamports / 1e9 }'; }; \
	so=target/mainnet/$$id/noirwire_orderbook.so; bytes=$$(( $$(wc -c < $$so) )); \
	rent=$$(on_devnet rent $$(( bytes + 45 )) --lamports 2>/dev/null | awk '/Rent-exempt minimum/ { print $$3 }' || true); \
	deployer=$$(on_devnet balance $$(solana-keygen pubkey $(SOAK_DEPLOYER_KEY)) --lamports 2>/dev/null | awk '{ print $$1 }' || true); \
	buffer=$$(on_devnet balance $$(solana-keygen pubkey $(SOAK_BUFFER_KEY)) --lamports 2>/dev/null | awk '{ print $$1 }' || true); \
	for read in "$$rent" "$$deployer" "$$buffer"; do [[ "$$read" =~ ^[0-9]+$$ ]] || { \
		echo "SOAK_SOLANA_URL did not answer with the rent and the balances. Nothing was sent." >&2; exit 1; }; done; \
	need=$$(( rent + 1000000000 )); held=$$(( deployer + buffer )); \
	echo "program $$id: $$so, $$bytes bytes"; \
	echo "rent it locks: $$(sol $$rent); the deployer holds $$(sol $$deployer) and its buffer $$(sol $$buffer)"; \
	(( held >= need )) || { \
		echo "The deploy needs the rent plus 1 SOL, $$(sol $$need), and the deployer and its buffer hold $$(sol $$held): send $$(sol $$(( need - held ))) to $$(solana-keygen pubkey $(SOAK_DEPLOYER_KEY)). Nothing was sent." >&2; \
		exit 1; }; \
	on_devnet program deploy $$so \
		--keypair $(SOAK_DEPLOYER_KEY) \
		--program-id $(SOAK_PROGRAM_KEY) \
		--upgrade-authority $(SOAK_ADMIN_KEY) \
		--buffer $(SOAK_BUFFER_KEY) \
		--max-sign-attempts 100 \
		--with-compute-unit-price 10000; \
	on_devnet program show $$id

# The crank, the keeper, the session bot and the inbox crediting bot on the soak's
# deployment, in the background. BOTS names which: the crank and the keeper unless
# given, since the other two serve the next layout's features only. Each has its own
# key, and a pid, a log and a health file under SOAK_RUN; a bot whose recorded pid
# still runs it is left alone, and soak-down stops each by that pid.
SOAK_BOTS := crank keeper sessions inbox-credit
SOAK_START_BOTS = $(or $(BOTS),crank keeper)
SOAK_STOP_BOTS = $(or $(BOTS),$(SOAK_BOTS))
SOAK_HEALTH_crank := CRANK_HEALTH_FILE
SOAK_HEALTH_keeper := KEEPER_HEALTH_FILE
SOAK_HEALTH_sessions := SESSIONS_HEALTH_FILE
SOAK_HEALTH_inbox-credit := INBOX_CREDIT_HEALTH_FILE
SOAK_ONLY_BOTS = $(if $(filter-out $(SOAK_BOTS),$(1)),echo "BOTS takes only $(SOAK_BOTS): not $(filter-out $(SOAK_BOTS),$(1)). Nothing was done." >&2; exit 1,true)
SOAK_PID = $(SOAK_RUN)/$(1).pid
SOAK_RUNNING = [ -f $(call SOAK_PID,$(1)) ] && \
	[[ "$$(ps -p "$$(cat $(call SOAK_PID,$(1)))" -o command= 2>/dev/null)" == *"ops/$(1).ts"* ]]
SOAK_START = if $(call SOAK_RUNNING,$(1)); then \
		echo "$(1) is running already, pid $$(cat $(call SOAK_PID,$(1)))."; \
	else \
		$(SOAK) $(DEPLOYED_AS) $(SOAK_HEALTH_$(1))=$(CURDIR)/$(SOAK_RUN)/$(1)-health.json \
			nohup $(TOOL_$(1)) >> $(SOAK_RUN)/$(1).log 2>&1 & echo $$! > $(call SOAK_PID,$(1)); \
		echo "$(1) started, pid $$(cat $(call SOAK_PID,$(1))): log $(SOAK_RUN)/$(1).log, health $(SOAK_RUN)/$(1)-health.json"; \
	fi;
SOAK_STOP = if $(call SOAK_RUNNING,$(1)); then \
		pid=$$(cat $(call SOAK_PID,$(1))); kill $$pid; \
		for _ in $$(seq 1 30); do kill -0 $$pid 2>/dev/null || break; sleep 1; done; \
		if kill -0 $$pid 2>/dev/null; then \
			echo "$(1), pid $$pid, still runs 30 s after it was told to stop." >&2; stuck="$$stuck $(1)"; \
		else rm -f $(call SOAK_PID,$(1)); echo "$(1) stopped, pid $$pid."; fi; \
	else rm -f $(call SOAK_PID,$(1)); echo "$(1) is not running from soak-bots."; fi;

soak-bots: sdk-build
	@$(call SOAK_ONLY_BOTS,$(SOAK_START_BOTS))
	@$(call SOAK_READY,$(foreach bot,$(SOAK_START_BOTS),$(SOAK_KEYS_$(bot))))
	@mkdir -p $(SOAK_RUN); $(call PROGRAM_KEY_ID,$(SOAK_PROGRAM_KEY)); \
	$(foreach bot,$(SOAK_START_BOTS),$(call SOAK_START,$(bot)))

# Stops only a recorded pid that still runs its bot's script, and reads no network.
soak-down:
	@$(call SOAK_ONLY_BOTS,$(SOAK_STOP_BOTS))
	@stuck=; $(foreach bot,$(SOAK_STOP_BOTS),$(call SOAK_STOP,$(bot))) \
	[ -z "$$stuck" ] || { echo "Still running:$$stuck." >&2; exit 1; }

# The sim's house maker and takers on the soak's deployment, funded by the faucet
# soak-faucet names. This prints the command to run in the sim's repository rather
# than running it: the sim takes its bots' seeds from its own .env.devnet.local, one
# for each market's maker and then one for each taker, and keeps its pid and log where
# it keeps them for every devnet run. The settings the command names win over that
# file, which node's --env-file never lets override a setting already given.
soak-sim:
	@$(call SOAK_HAS_KEYS,gate faucet)
	@grep -qs '"faucet"' $(SOAK_DEPLOYMENT) || { \
		echo "$(SOAK_DEPLOYMENT) is missing or names no faucet, which funds the sim's takers: run make soak-setup, then make soak-faucet AMOUNT=<whole tokens>. Nothing was printed." >&2; \
		exit 1; }
	@echo "In the sim's repository, with one seed in its .env.devnet.local for each market's house maker, then one for each taker:"
	@echo "cd $(abspath $(SIM_REPO)) && DEPLOYMENT_PATH=$(CURDIR)/$(SOAK_DEPLOYMENT) GATE_SECRET_KEY_FILE=$(CURDIR)/$(call SOAK_KEY,gate) FAUCET_SECRET_KEY_FILE=$(CURDIR)/$(call SOAK_KEY,faucet) NOISE_TAKERS_ENABLED=1 NOISE_TAKER_COUNT=10 LIQUIDATOR_ENABLED=0 DATA_DIR=./data/soak make devnet-start"

.PHONY: soak-deploy soak-setup soak-status soak-smoke soak-faucet soak-fund soak-access soak-markcheck \
	soak-float-topup soak-drills soak-owner-actions soak-pause soak-market-status soak-next-layout \
	soak-next-admin soak-pool-pages soak-exit soak-bots soak-down soak-sim

clean:
	rm -rf $(LOCALNET) target/debug target/release target/sbpf-solana-solana target/sbpfv3-solana-solana target/declared sdk/dist sdk/*.tgz mcp/dist
