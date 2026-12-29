/**
 * The admin's steps on the next layout once it is active, one a run:
 *
 *   ACTION=features OPEN=<a feature> | CLOSE=<feature,feature>
 *   ACTION=update-market MARKET=<id> [OPEN_INTEREST_CAP=<lots>] [POSITION_CAP=<lots>]
 *     [MAX_PRICE_AGE=<seconds>] [IM_BPS=<bp>] [MM_BPS=<bp>] [OVERRIDE=yes]
 *   ACTION=market-status MARKET=<id> STATUS=paused|reduce-only
 *   ACTION=market-status MARKET=<id> STATUS=active
 *     [REFERENCE=<USD of one whole base token> REFERENCE_OVERRIDE=yes]
 *   ACTION=create-market MARKET=<launch market id> OPEN_INTEREST_CAP=<lots>
 *   ACTION=heap MARKET=<id>
 *   ACTION=market-ext MARKET=<launch market id>
 *   ACTION=custody-cap CAP=<atoms> [STAGE=<the meter's stage, or one above>]
 *   ACTION=inbox-skip DEPOSITOR=<public key> [SKIP_CONFIRMED=yes]
 *   ACTION=sizing KEEPER_STEPS=<steps> GAPS=<bp,bp,bp> SHARES=<bp,bp,bp>
 *   ACTION=loss-settings PROFIT_WAIT=<seconds> DEAD_AFTER=<seconds>
 *   ACTION=insurance-spent MARKET=<id>
 *   ACTION=session-authority AUTHORITY=<public key>
 *   ACTION=market-access MARKET=<0 to 7> MAKERS=listed|open TAKERS=listed|open
 *   ACTION=seat-access OWNER=<public key> TAKER_MARKETS=<ids,ids>|none BLOCKED=yes|no
 *   ACTION=fund-insurance AMOUNT=<whole USDC>
 *   ACTION=shared-budget SEAT=<the house maker's seat> SHOW_CAP=<atoms>
 *   ACTION=vault-init CAP_TOTAL=<atoms> CAP_HOLDER=<atoms> MIN_DEPOSIT=<atoms>
 *     FLOOR=<atoms> EPOCH_SECONDS=<seconds> IMPAIR_GRACE=<seconds>
 *     MARK_AGE=<seconds>
 *   ACTION=vault-mode MODE=closed|allowlist
 *   ACTION=vault-bot BOT=<public key>|none
 *   ACTION=vault-allow OWNER=<public key> ALLOWED=yes|no
 *   ACTION=vault-limits CAP_TOTAL=<atoms> CAP_HOLDER=<atoms> MIN_DEPOSIT=<atoms>
 *     FLOOR=<atoms> EPOCH_SECONDS=<seconds> IMPAIR_GRACE=<seconds>
 *     MARK_AGE=<seconds>
 *   ACTION=vault-bootstrap FUNDER=<public key> FUNDER_SEAT=<its seat>
 *     BOOT_EQUITY=<atoms> BOOT_LOCKED=<shares>
 *     [FUNDER_KEY=<its key file, with APPLY=yes>]
 *   ACTION=inbox-setup SWEEP_TO=<token account> MIN_DEPOSIT=<atoms>
 *   ACTION=inbox OPEN=yes|no MIN_DEPOSIT=<atoms>
 *   ACTION=inbox-mark [TO_SEQ=<seq>]
 *   ACTION=inbox-sweep
 *   ACTION=inbox-sweep-seen
 *   ACTION=inbox-mode MODE=1|0
 *   ACTION=inbox-refund SEQ=<seq> [TO=<token account>]
 *   ACTION=claim-book [CLOSE=yes]
 *   ACTION=legacy-claims
 *   ACTION=wind-down MARKET=<id> PRICE=<settlement price, in the mark's units>
 *   [APPLY=yes]
 *
 * `ACTION=help` prints one line on each step and reads nothing.
 *
 * `features` opens the feature `OPEN` names or closes those `CLOSE` names, by the
 * contract's feature names, and changes no other bit of the root record's gates
 * (`set_features_v4`: one newly set bit a call, each with its prerequisites).
 * A change that opens `group_wait`, by its own name or by a gate under it, is
 * refused first while a gate under it is closed or profit waits on any perp
 * market, and names every perp market's risk page, which the program reads.
 * `update-market` writes a market's limits back with the figures given
 * (`update_market_v4`), refusing first a figure that makes no sense, a margin
 * change the program refuses (on an active market, maintenance up more than 100
 * bp, or up at all while the exchange or the market is paused or on a market
 * with no extension) and a cap more than doubled unless OVERRIDE=yes. The
 * program takes a rise of maintenance in two sends of the same line: the first
 * announces it in the market's extension and lands nothing else, and the same
 * line sent again a full day later, a day in which neither the exchange nor
 * the market was paused, applies the whole call. The dry run says which a send
 * does, and the read-back takes either. `market-status` restricts or resumes a
 * market (`restrict_market_v4`, `resume_market_v4`), each naming the market's
 * extension when it has one; a resume runs the mark check's checks and is
 * refused unless all pass: the mark within 100 bp of the outside price, the
 * median of the market's public sources fetched now, fresh and free of a price
 * incident, the USDC guard passing, no recorded shortfall, insurance covering
 * the open interest cap, the admin not the upgrade authority, and the keeper
 * funded and seen running. When fewer than two of those sources answer with a
 * fresh price the resume refuses, and the outside price is then typed,
 * REFERENCE with REFERENCE_OVERRIDE=yes, printed first on an OVERRIDE line.
 * `create-market` creates a launch market with the launch's settings and the
 * cap given (`create_market_v4`), grows its book and tape, and finalises it and
 * restricts it to paused in one transaction, so it opens only by a resume with
 * its outside price check; a market a run created and did not finish is taken up
 * where it stands, with nothing created again. `heap` creates a perp market's
 * trigger heap (`add_heap_v4`) or grows it by a step (`grow_heap_v4`), and
 * `market-ext` gives a launch market its extension with the launch's funding
 * settings for its class (`attach_market_ext_v4`). `custody-cap` sets the custody
 * meter's cap (`set_custody_cap_v4`), and `inbox-skip` passes the stuck record of
 * the deposit inbox (`inbox_skip_v4`), printing what a skip does first and
 * sending only with `SKIP_CONFIRMED=yes`. `sizing` writes the sizing settings
 * (`set_sizing_v4`), one figure a group for the gaps and the shares: crypto,
 * stocks and index, metals; first it prints every perp market against them.
 * While the sizing bit is set, `update-market` names the ledger and every perp
 * market's risk page, which the check reads. `loss-settings` writes the profit
 * wait and the dead-feed age (`set_loss_settings_v4`), `insurance-spent` zeroes a
 * market's insurance spend (`clear_insurance_spent_v4`) and `session-authority`
 * names the key that may open and close sessions beside the admin
 * (`set_session_authority_v4`). `market-access` switches a market's maker and
 * taker lists (`set_market_access_v4`) and `seat-access` sets a seat's taker list
 * and block, keeping its maker list (`set_seat_access_v4`). `fund-insurance`
 * moves the admin's USDC into the insurance seat (`fund_insurance_v4`), moving
 * what the admin holds on Solana into the rollup first. `shared-budget` gives the
 * house maker's seat its shared budget and makes it the house seat
 * (`enable_shared_budget_v4`), which the unpause checks for. `vault-init` creates
 * the vault closed with the limits given, each one typed (`vault_init_v4`), refused
 * while the `vault` gate is closed, the exchange is paused or a vault exists;
 * `vault-mode` sets its door to closed or an allowlist (`vault_set_mode_v4`), and
 * `vault-bot` names the one key that may trade the vault seat, or revokes it with
 * `BOT=none` (`vault_set_bot_v4`). `vault-allow` lets a holder request deposits
 * or takes that away (`vault_allow_v4`), refusing a change that changes nothing
 * and an allow with the holder table full, and `vault-limits` writes every limit
 * of the vault (`vault_set_limits_v4`). `vault-bootstrap` moves a token amount
 * once from the funder's seat into the vault for shares locked for ever
 * (`vault_bootstrap_v4`): the funder signs beside the admin, with the key in
 * `FUNDER_KEY`, which is read only with APPLY=yes. `inbox-setup` and
 * `inbox` set up and configure the deposit inbox on Solana (`init_inbox`,
 * `configure_inbox`); `inbox-mark` marks its pending deposits (`ack_inbox`),
 * each bound for credit only when the rollup, read at finalized commitment,
 * shows its depositor a usable view and a credit it would make now, within
 * the custody cap with the records ahead of it, and with a seat held or one
 * free for an amount at the seat minimum, and refundable otherwise, printing a
 * line a record with its mark and what a credit would wait on; `inbox-sweep` pays the deposits bound
 * for credit to the sweep owner (`sweep_inbox`), no further than the cursor has
 * decided at finalized commitment. The upgrade authority signs `inbox-setup` and
 * the inbox admin the other three, so the command prints them for it to sign in
 * its own wallet and sends nothing. `inbox-sweep-seen` records in the rollup
 * the sweeps the inbox shows (`acknowledge_sweep_v4`), and `inbox-mode` opens
 * or closes the deposit route (`set_inbox_mode_v4`), refusing mode 1 while the
 * cursor or the custody meter is not ready. `inbox-refund` pays a record marked
 * refundable to `TO`, another token account of the inbox's mint its depositor
 * owns with no delegate (with `TO` left out, one the depositor already holds,
 * refused where it holds none, so an account is made for it only once), when
 * its associated token account is closed or frozen
 * (`refund_deposit`); anyone may send that, so it goes on Solana with the admin
 * paying the fee, after the record and the account are read at finalized
 * commitment and refused unless the program would take them. `wind-down` closes a
 * perp market whose feed has been silent for the dead-feed age at the
 * settlement price PRICE (`start_wind_down_v4`), refusing first a market with
 * no extension or no mark, one wound down already, and a price outside the
 * market's move band of its last mark; it prints what users are told, and its
 * read-back gives the price, the short lots and the seats left to settle.
 * `claim-book` creates the claim book, the one account that holds what records
 * that left the deposit queue are owed (`add_claim_book_v4`), and grows it to
 * its most (`grow_claim_book_v4`), one call a transaction, reading its length
 * back after each, so a run stopped half way is sent again; the route's mode 1
 * and the intake open only once the book is there, and `inbox-mark` binds a
 * record for credit only while the book has a slot for it. With `CLOSE=yes` it
 * closes the book (`close_claim_book_v4`), refusing first one that holds a
 * claim, an open route or intake, and a deposit not yet marked, decided, swept
 * and acknowledged. `legacy-claims` prints every deposit claim account left from
 * before the book, and sends nothing.
 *
 * The command shows the instructions it would send, and without APPLY=yes it
 * loads no key and sends nothing. With it, it loads the admin key, simulates the
 * call, stops on a refusal with the program's error, and sends. After sending,
 * and on every run of a step signed on Solana, it reads back what was sent and
 * fails unless it reads as sent. docs/LAUNCH.md is the runbook.
 *
 * The Makefile is the way in (`make local-next-admin`,
 * `make rehearsal-next-admin`, `make mainnet-next-admin`).
 */
import { EXCHANGE_LAYOUT_NEXT } from "../sdk/dist/index.js";
import { DRY_RUN_LINE, adminSigner } from "./administering";
import { rollupIsRunBy, run, sendingAs } from "./deployment";
import { shown } from "./leaving";
import { exchangeInRollup } from "./market";
import { nextAdminRequest } from "./next-admin-request";
import {
  adminContext,
  nextAdminHelp,
  simulatedAndSent,
  stepOf,
} from "./next-admin-steps";
import { instructionLines } from "./next-layouting";
import { deployedAsBuilt } from "./program";
import { until } from "./sending";

if (process.env.ACTION === "help") {
  for (const line of nextAdminHelp()) console.log(line);
  process.exit(0);
}

run(async (on) => {
  const request = nextAdminRequest(process.env);
  if (on.profile === "mainnet") await deployedAsBuilt(on);
  await rollupIsRunBy(on);
  shown("network", `${on.network}, program ${on.instructions.programId}`);
  const exchange = await exchangeInRollup(on);
  if (exchange.layout !== EXCHANGE_LAYOUT_NEXT) {
    throw new Error(
      "The next layout is not active: move the exchange first (the next-layout command). Nothing was sent.",
    );
  }
  const step = stepOf(request);
  const dryContext = await adminContext(on, exchange, exchange.admin);
  if (step.signedOnSolanaBy) {
    if (request.apply) {
      throw new Error(
        `This is signed on Solana by ${step.signedOnSolanaBy}, not this machine's admin key: sign the instructions shown in its own wallet, then run this again without APPLY to read it back. Nothing was sent.`,
      );
    }
    const pending = await step.readBack(dryContext, request);
    if (pending !== null) {
      shown("read back", `${pending}: nothing is left to sign`);
      return;
    }
    for (const instruction of await step.build(dryContext, request)) {
      for (const line of instructionLines(instruction)) {
        shown("to sign", line);
      }
    }
    return;
  }
  if (!request.apply) {
    for (const instruction of await step.build(dryContext, request)) {
      for (const line of instructionLines(instruction)) {
        shown("would send", line);
      }
    }
    console.log(DRY_RUN_LINE);
    return;
  }
  const admin = adminSigner(on, exchange.admin);
  const context = await adminContext(on, exchange, admin.publicKey);
  const instructions = await step.build(context, request);
  await (step.send
    ? step.send(context, request, admin, instructions)
    : simulatedAndSent(
        await sendingAs(on, admin),
        instructions,
        admin,
        request.action,
      ));
  shown(
    "read back",
    await until(
      () => step.readBack(context, request),
      `${request.action} to read back as sent`,
    ),
  );
});
