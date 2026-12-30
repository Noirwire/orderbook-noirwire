# Proof map

What checks each engine function that moves money, where the engine rounds and who keeps
the remainder, and which classes of money each call of the test world may move.
`crates/engine/tests/proof_map.rs` holds this file against the tree, inside
`cargo test -p noirwire-orderbook-engine`.

## What the checker holds

- Every `pub fn` in `crates/engine/src` that takes by `&mut` a ledger (`LedgerMut`), a
  market (`MarketMut`, `MarketParams`), the pool (`OverflowStore`), the custody meter
  (`Meter`), a funding clock (`FundingClock`, `BookHeader`), a wind-down (`WindDown`) or a
  vault (`Vault`), and every `pub fn` taking `&mut self` on `Vault`, `VaultState`, `Inbox`,
  the inbox `Cursor`, `Meter` and `Census`, has a row in a money table below or in
  [Functions that move no money](#functions-that-move-no-money) with its reason.
- Every function a table names exists in the file its row names.
- Every test, fuzz target, Kani harness and Lean theorem a table names exists, and every
  row of a money table names at least one.
- [The money table](#the-money-table) is the one the test world checks after every call
  (`MONEY_TABLE` in `crates/engine/tests/common/mod.rs`).

It checks that a decision was made for each function, not that its tests are good. A test
named here calls the function, directly or through a test rig wrapper such as
`World::place`, which does not show that every branch is asserted. Line coverage and
mutation testing measure that.

## Reading the tables

- Tests: `file::test` is a test in `crates/engine/tests/file.rs`, and `file` alone is the
  whole file. Property tests are among them.
- Fuzz: a target in `crates/engine/fuzz/fuzz_targets/`.
- Lean: `lean_x` is a differential test in `crates/engine/tests/` that runs the model and
  the engine on the same inputs. `Module.lean::name` is a theorem in
  `lean/NoirWire/Module.lean`, about the model only unless a differential test in the same
  cell ties the two.
- Kani: `path::harness`, the path under `crates/engine/`.
- `pending` before a file names the file a check is being written in. The checker does not
  look for it; the row is flipped to the test once it lands.
- Checks that touch many rows are not repeated in each: `properties` (every invariant after
  every operation of random histories), `differential` (a second Rust model of perp
  matching), `fuzz` (hostile arguments never panic, and a refused call changes nothing),
  and the money table, checked after every call of the test world.

## Matching and orders

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `place_order` | `orders.rs` | fills, balances, locks, positions, fees, open interest | `spot_rules::s5_a_resting_bid_survives_a_fee_change_without_losing_or_inventing_tokens`, `exchange_rules` | none | none | none |
| `place_order_under` | `orders.rs` | the same | `perp_rules::s6_a_fill_moves_base_and_quote_and_the_taker_fee_leaves_collateral`, `spot_rules::s5_the_taker_pays_the_fee_rounded_up_to_the_fee_seat_and_the_maker_pays_nothing`, `shared_orders` | `world` | `lean_model` (spot, no fee), `Proofs.lean::place_cash`, `Settlement.lean::place_bystander` | none |
| `place_order_within` | `orders.rs` | the same, under a step budget | `stale_fills`, `stopped_exchange` | `orders`, `exits` | none | none |
| `place_shared_order` | `shared_fill.rs` | rests a quote on a shared budget | `shared_orders` | `orders` | `lean_shared_fill` (the size rule, not the order), `SharedFill.lean::clip_sequence` | none |
| `cancel_order` | `orders.rs` | releases locks and open lots | `spot_rules::s5_cancel_returns_whatever_the_order_still_has_locked`, `exits::the_owner_cancels_its_stop_and_gets_back_everything_it_held` | `orders`, `exits` | `lean_model`, `Proofs.lean::cancel_ledger` | none |
| `cancel_all` | `orders.rs` | the same, for every order of a seat | `full_book::cancel_all_on_a_full_book_keeps_every_other_order_in_its_order` | `orders`, `exits`, `world` | none | none |

## Deposits, withdrawals, fees, seats

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `deposit` | `seats.rs` | collateral or a token into a seat | `exchange_rules`, `custody_meter` | `world`, `exits`, `isolated`, `loss` | setup only | none |
| `withdraw` | `seats.rs` | a debit after funding settles | `perp_rules::s6_a_withdrawal_needs_collateral_that_covers_it_and_initial_margin_afterwards`, `perp_rules::s6_unrealised_profit_is_not_withdrawable_beyond_collateral` | `exits` | `lean_loss` (moves to spot) | none |
| `withdraw_held` | `loss.rs` | a withdrawal under the holds and the profit wait | `frozen_withdrawals`, `loss::what_leaves_never_exceeds_what_was_paid_in_and_profit_that_finished_waiting` | none | `lean_loss`, `LossProofs.lean::withdraw_waiting_le_principal`, `LossProofs.lean::withdrawn_le_paid_and_released` | none |
| `principal_after_deposit`, `principal_after_withdrawal`, `set_principal` | `loss.rs` | principal | `loss::a_principal_follows_payments_and_never_exceeds_what_was_held`, `loss::principal_is_never_above_net_payments_nor_negative` | none | `lean_loss` | none |
| `collect_fees` | `seats.rs` | the fee seat out of custody | `venue_rules::s6_fee_collateral_cannot_be_collected_while_a_shortfall_is_recorded`, `custody_meter` | none | none | none |
| `move_fees_to_insurance` | `seats.rs` | the fee seat to the insurance seat | `venue_rules`, `properties` | none | none | none |
| `take_seat`, `open_reserved_seat`, `push_new_seats` | `seats.rs` | open seats that hold nothing | `seat_slots::a_fresh_list_hands_out_the_lowest_seat_first_and_a_full_table_refuses`, `exchange_rules` | `world`, `exits` | none | none |
| `close_seat`, `release_if_empty`, `release_empty_seats` | `seats.rs` | give back a seat that holds nothing | `seat_slots::release_empty_seats_skips_pinned_debtor_reserved_and_funded_seats`, `seat_slots::closing_a_pinned_seat_releases_it` | none | none | none |
| `close_seat_listing`, `release_if_empty_listing` | `seats.rs` | the same, keeping a seat that lists an exit | `exits::a_seat_that_lists_an_exit_is_neither_released_nor_closed_until_the_exit_is_gone` | none | none | none |
| `close_seat_pooled`, `release_empty_seats_listing` | `seats.rs` | the same, and the principal goes to zero | `loss::a_seat_given_back_has_its_principal_set_to_zero` | `exits` | `lean_loss`, `LossProofs.lean::giveBack_no_principal` | none |
| `set_seat_access` | `seats.rs` | cancels a seat's orders and releases their locks | `access_lists` | none | none | none |

## Margin mode

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `set_margin_mode`, `move_isolated` | `isolated.rs` | collateral into and out of a bucket | `isolated`, `bucket_isolation` | `isolated`, `orders` | `lean_isolated`, `Isolated.lean::step_conserves` | none |

## Liquidation, shortfall, insurance

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `liquidate` | `liquidation.rs` | takeover, penalty, insurance, shortfall | `perp_rules::s8_a_long_is_taken_over_at_mark_less_the_penalty_up_to_the_requested_size`, `venue_rules::s8_3a_the_penalty_is_split_between_the_insurance_seat_and_the_liquidator`, `liquidation_rounding`, `liquidation_rows`, `open_interest` | `world`, `isolated` | `lean_isolated` (bucket accounting only), `lean_perp::liquidation_size_and_penalty_agree_with_the_lean_model`, `Perp.lean::liquidationSize_restores`, `Perp.lean::penalty_total_le_equity` | none |
| `liquidate_range` | `liquidation.rs` | the same over seats | `liquidation_range::a_range_equals_the_single_calls_on_the_same_world` | none | none | none |
| `liquidate_accounts` | `liquidation.rs` | the same over markets | `isolated::an_account_wide_sweep_judges_each_bucket_and_the_cross_account_apart`, `liquidate_accounts_calls::a_sweep_takes_every_due_account_and_leaves_the_sound_one`, `liquidate_accounts_calls::a_sweep_stops_at_its_takeover_limit_and_the_next_call_goes_on_from_its_cursor` | none | none | none |
| `liquidate_with`, `liquidate_range_with` | `loss.rs` | the same under an insurance room and the house | `loss::the_insurance_seat_pays_a_shortfall_only_up_to_the_room`, `loss::penalty_income_in_a_sweep_never_widens_the_room`, `loss::the_houses_take_conserves_money_and_keeps_it_at_maintenance` | `loss`, `world` | `lean_loss::the_loss_bounds_agree_with_the_lean_model` (single calls, not the range), `LossProofs.lean::penalty_within_equity`, `LossProofs.lean::house_pays_at_most_deficit` | none |
| `liquidate_range_metered` | `loss.rs` | the same, metered | `liquidation_range::a_metered_sweep_stops_where_its_room_ends_and_the_next_call_from_there_finishes_it_as_one_call_would` | none | none | none |
| `liquidate_accounts_metered` | `loss.rs` | the same, metered | `liquidation_accounts::an_account_wide_pass_equals_the_single_calls_seat_by_seat` | `liquidation_accounts` | none | none |
| `cover_shortfall` | `seats.rs` | the insurance seat, then the fee seat, pay a flat seat's debt | `perp_rules::s8_a_flat_target_with_negative_equity_is_covered_by_the_insurance_seat`, `reconcile_sweep` | none | `lean_isolated`, `Isolated.lean::cover_bounded` | none |
| `cover_shortfall_range` | `seats.rs` | the same over seats | `liquidation_range::covering_a_range_equals_the_single_covers_summed` | none | none | none |
| `cover_shortfall_with` | `loss.rs` | the same under a room | `loss::a_cover_pays_from_the_insurance_seat_only_up_to_the_room` | `loss`, `isolated` | `lean_loss::the_loss_bounds_agree_with_the_lean_model`, `LossProofs.lean::cover_within_record` | none |
| `cover_shortfall_range_with` | `loss.rs` | the same over seats | `shortfall_range::one_room_is_shared_by_the_range_and_the_insurance_above_it_is_kept`, `shortfall_range::a_range_that_runs_out_of_insurance_pays_in_seat_order_and_keeps_the_rest_recorded`, `shortfall_range::a_range_across_home_pages_pays_each_bucket_on_its_own_page` | `loss` | none | none |
| `reconcile_shortfall`, `reconcile_shortfall_named` | `seats.rs` | lowers a recorded shortfall | `reconcile_sweep::no_interleaving_lowers_a_record_below_what_flat_seats_owe`, `meter_sweep` | none | `lean_loss::the_loss_bounds_agree_with_the_lean_model` (the reconcile, not the named form), `LossProofs.lean::reconcile_to_owed` | none |
| `group_room`, `spent_by_group` | `loss.rs` | the insurance a group may spend | `loss::the_group_room_is_the_share_of_the_fund_before_its_spend_less_what_the_group_spent`, `loss::a_group_never_spends_above_its_cap` | `loss` | `lean_loss::the_loss_bounds_agree_with_the_lean_model` (the room, not what a group spent), `LossProofs.lean::spend_never_above_share` | none |
| `resume_market` | `seats.rs` | market status, held while a shortfall is recorded | `price_source`, `perp_rules` | none | none | none |

## Funding

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `update_funding` | `funding.rs` | the funding index and carry | `perp_rules::s7_the_step_is_clamped_at_the_mark_of_the_update_and_the_carry_keeps_the_rest`, `perp_rules::s7_longs_pay_and_shorts_receive_when_the_index_rose`, `funding_bounds::s13_8a_the_index_and_carry_add_up_to_the_sum_of_the_steps`, `funding_carry_identity::an_interval_adds_its_step_to_the_carry_and_moves_the_index_by_the_whole_atoms`, `funding_carry_identity::what_the_longs_pay_the_short_receives_however_often_each_settles` | none | `lean_perp::funding_settlement_agrees_with_the_lean_model` (settling at an index, not the update), `Perp.lean::funding_zero_sum`, `Perp.lean::settle_idempotent` | none |
| `settle_clock` | `funding_clock.rs` | the index and carry | `funding_conservation` | none | `lean_funding_clock`, `FundingClock.lean::settle_payments_zero` | none |
| `touch_clock`, `start_clock`, `house_moved` | `funding_clock.rs` | clock state, the house's net lots | `funding_clock::a_call_five_hours_late_writes_the_five_steps_one_at_a_time_would_write`, `closed_sessions`, `funding_conservation` | `world` | `lean_funding_clock` | none |
| `stop_clock` | `funding_clock.rs` | drops the step in progress | `funding_clock::an_idle_clock_never_holds_a_resume_and_a_running_one_until_it_settles_in_the_pause` | none | none | none |
| `change_session` | `funding_clock.rs` | the session; settles the clock | `funding_clock::a_closed_span_is_never_charged_and_the_reopening_moves_nothing`, `closed_sessions` | none | `lean_funding_clock` | none |
| `apply_steps`, `step_units` | `funding_clock.rs` | index arithmetic | `funding_clock::steps_in_closed_form_equal_steps_one_at_a_time`, `funding_carry_identity::steps_split_over_two_calls_leave_the_index_and_carry_of_one_call` | none | `lean_funding_clock`, `FundingClock.lean::applySteps_conserves` | none |
| `funding_rate_micro_bp`, `hourly_rate_micro_bp`, `hourly_index_step` | `funding_rate.rs` | the rate and the index step | `funding_rate::a_step_loses_nothing_and_never_moves_farther_than_the_rate` | none | `lean_funding_rate`, `FundingRate.lean::indexStep_conserves`, `FundingRate.lean::totalPayment_zero` | none |

## Exits and triggers

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `set_exits`, `replace_exit`, `cancel_exit`, `cancel_exits`, `reap_exits`, `check_attached` | `exits.rs` | exit records, which bound how much may close | `exits` | `exits` | `lean_exit_room` (room counting only), `ExitRoom.lean::first_never_refused` | none |
| `attach_exits` | `exits.rs` | arms exits against fills | `exits`, `rounding_sinks::no_slicing_of_an_orders_fills_changes_what_its_exit_closes` | `exits` | `lean_exit_room` | none |
| `fire_exits` | `exits.rs` | places closing orders | `exits::a_stop_fires_once_the_mark_crosses_and_closes_the_whole_position_with_the_owners_order` | `exits` | `lean_exit_fire::exit_firing_agrees_with_the_lean_model`, `ExitFire.lean::pass_never_twice`, `ExitFire.lean::armed_within_filled` | pending `tests/exits_kani.rs` |
| `fire_triggers` | `triggers/fire.rs` | places closing orders | `triggers::a_pass_closes_what_the_records_authorize_and_never_more` | none | none | none |

## Wind-down

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `start_wind_down`, `settle_wound_down`, `wound_down_value` | `wind_down.rs` | closes every position at one price, pays shortfall | `wind_down::a_long_and_a_short_settle_at_the_price_with_their_funding_and_nothing_else`, `wind_down::every_settlement_keeps_money_and_a_second_one_changes_nothing`, `wind_down_edges::a_seat_left_in_debt_is_not_settled_or_charged_a_second_time`, `wind_down_edges::the_room_covers_only_what_the_last_settlement_lost_and_the_rest_is_recorded_there` | `wind_down` | `lean_loss::the_loss_bounds_agree_with_the_lean_model` (settlement, not the start's refusals), `LossProofs.lean::settled_keeps_worth`, `LossProofs.lean::settle_zero_sum` | none |

## Vault

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `Vault::bootstrap`, `Vault::request_deposit`, `Vault::cancel_deposit`, `Vault::request_withdraw`, `Vault::claim`, `Vault::seal`, `Vault::set_limits` | `vault.rs` | shares, pending deposits, claims | `vault`, `vault_round_trip` | `vault` | `lean_vault`, `VaultPromises.lean::seal_dust_identity`, `VaultProofs.lean::settle_mint_le` | none |
| `VaultState::init`, `VaultState::bootstrap`, `VaultState::request_deposit`, `VaultState::cancel_deposit`, `VaultState::request_withdraw`, `VaultState::claim`, `VaultState::close_epoch`, `VaultState::set_limits` | `vault_account.rs` | cash between the seats and the vault | `vault_account::rounding_goes_against_the_caller_and_the_price_never_falls_at_a_close`, `vault_account::the_order_of_requests_changes_no_holder_s_result` | none | `lean_vault_account`, `VaultAccountPromises.lean::apply_ledger` | none |
| `open_vault_seats` | `vault_account.rs` | opens the vault seat and the escrow seat | `vault_account`, `refusal_leaves_bytes::a_vault_that_finds_one_free_seat_is_refused` | none | `lean_vault_account` | none |

## Deposit inbox and custody counts

| Function | File | Moves | Tests | Fuzz | Lean | Kani |
| --- | --- | --- | --- | --- | --- | --- |
| `Inbox::deposit`, `Inbox::acknowledge`, `Inbox::sweep`, `Inbox::refund` | `inbox.rs` | the deposited, credited, swept and refunded totals | `inbox` | `inbox` | `lean_inbox`, `Inbox.lean::paid_le_deposited` | none |
| `Cursor::credit`, `Cursor::claim`, `Cursor::skip` | `inbox.rs` | credits seats | `inbox` | none | `lean_inbox`, `Inbox.lean::booked_eq` | none |
| `Cursor::acknowledge_sweep` | `inbox.rs` | the swept acknowledgment | `inbox::the_coverage_vector_of_the_sweep_acknowledgment` | none | none | none |
| `Meter::book_inflow`, `Meter::book_insurance`, `Meter::book_outflow`, `Meter::book_covered_outflow`, `Meter::set_cap` | `meter.rs` | booked custody and its cap | `custody_meter::the_meter_books_what_the_seats_are_owed_after_any_sequence` | none | none | none |
| `scan_shortfall`, `apply_sweep` | `meter.rs` | the surplus; lowers a recorded shortfall | `meter_sweep::no_interleaving_lets_an_apply_lower_a_record_below_what_flat_seats_owe` | none | none | none |
| `Census::read`, `Census::finish`, `meter_at_switch`, `require_stats_carried` | `migration.rs` | counts, and books what is owed at the switch | `migration` | none | `lean_migration` (the stats check is not sent to the model), `MigrationProofs.lean::move_preserves` | none |

## Crate-visible functions

Integration tests cannot call these, so each is checked through the public functions above,
and by a Kani harness next to it where the Kani column names one.

| Function | File | Moves | Kani |
| --- | --- | --- | --- |
| `credit`, `debit`, `credit_token` | `math.rs` | every balance change, and the balance cap | none |
| `credit_signed` | `math.rs` | every collateral change | `src/math.rs::a_signed_credit_lands_exactly_or_changes_nothing`, `src/math.rs::two_signed_credits_that_land_end_where_their_sum_does` |
| `bps_ceil` | `math.rs` | every fee, lock, penalty and gap rounding | `src/math.rs::a_bps_share_is_refused_only_past_u128`, `src/math.rs::a_bps_share_rounds_up_by_less_than_one_atom` (amounts below 2^32) |
| `settle_slot`, `apply_trade` | `margin.rs` | funding per position; position, quote and realised profit | `src/margin.rs::settling_funding_moves_quote_the_way_the_index_moved_and_only_once`, `src/margin.rs::settling_a_long_takes_exactly_base_times_the_index_move`, `src/margin.rs::settling_a_short_takes_exactly_base_times_the_index_move` (positions below 2^32 lots), `src/margin.rs::a_fill_moves_the_position_and_its_money_by_price_times_lots` |
| `settle_positions`, `settle_in_focus` | `margin.rs` | the funding of every position a call reads | none |
| `split_fee` | `orders.rs` | the fee seat's and the insurance seat's parts of a fee | `src/orders.rs::a_fee_splits_into_two_parts_that_add_up_to_it`, `src/orders.rs::the_insurance_part_of_a_fee_rounds_down_by_less_than_one_atom` (fees below 2^32) |
| `attempt_place`, `attempt_place_with` | `orders.rs` | the matching call and its undo | none |
| `release_order`, `release_seat_orders`, `close_order_slot` | `book.rs` | locks and open lots | none |
| `rest_shared`, `end_shared_order` | `shared_fill.rs` | shared-order accounting | none |
| `pay_shortfall` | `liquidation.rs` | the insurance seat, then the fee seat, toward a debt | `src/liquidation.rs::a_shortfall_is_paid_insurance_first_and_its_parts_add_up_to_the_debt` |
| `liquidate_ruled`, `liquidate_range_ruled`, `liquidate_accounts_ruled`, `settle_shortfall` | `liquidation.rs` | takeover and shortfall payment | none |
| `settle_bucket_shortfall`, `cover_buckets`, `close_buckets` | `isolated.rs` | bucket debt and bucket cash | none |
| `withdraw_unheld`, `sweep_seats` | `seats.rs` | the body of a withdrawal; the sum of debts | none |
| `credit_parent_fills` | `exits.rs` | fills counted toward attached exits | none |
| `commit_seat`, `commit_wide`, `Tx::put`, `Journal::rollback` | `journal.rs` | whether a change is stored or undone | none |
| `OverflowStore::write`, `OverflowStore::commit`, `OverflowStore::rollback` | `overflow.rs` | the same, for the pool | none |

## Functions that move no money

The collection rule finds these, and none of them changes a balance, a position, a record
of shortfall or a share.

| Function | File | Why |
| --- | --- | --- |
| `reset_seat_epoch` | `seats.rs` | moves the seat to its next epoch, which kills the trigger records set under an earlier one |
| `set_market_access`, `set_next_market_access` | `seats.rs` | switch a market's maker and taker lists on or off; no order is cancelled |
| `reset_price`, `sync_source` | `price.rs` | set the mark, the incident and the market status |
| `Inbox::configure` | `inbox.rs` | sets the open flag and the minimum deposit |
| `Cursor::set_mode` | `inbox.rs` | sets whether the cursor reads the inbox |
| `Vault::allow`, `Vault::set_mode` | `vault.rs` | the allowlist and the deposit mode |
| `VaultState::allow`, `VaultState::set_door`, `VaultState::set_bot` | `vault_account.rs` | the allowlist, the door and the key that trades the vault seat |

## Lean theorems with no differential test

| Lean | State |
| --- | --- |
| `Perp.lean::countedEquity_afterTakeover`, `Perp.lean::maintenance_afterTakeover` | proved on the model; `lean_perp` compares the liquidation size and penalty, not the seat the model holds after a takeover |
| `Perp.lean::collateral_monotone`, `Perp.lean::maintenance_reduce`, `Perp.lean::initial_implies_maintenance`, `Perp.lean::unpriced_leg_never_shields` | proved on the model; `lean_margin` compares the margin and liquidatable answers they are about |
| `Trace.lean::trace_maker`, `Trace.lean::trace_lifecycle`, `Fairness.lean::place_rename` and the other multi-step theorems of Trace.lean, Fairness.lean, Liveness.lean and Settlement.lean | model only; `lean_model` compares single operations on a spot market with no fee |
| `ExitRoom.lean::grow_counterexample` | about a condition the engine does not use |

## Rounding sinks

Every division on a money path, which way it rounds, and who keeps what it cuts off. One
atom is the smallest unit of the quote token.

Not rounded at all: funding per position is `base * (index - checkpoint)` in whole atoms
(`settle_slot`); realised profit uses no division (`apply_trade`); margin checks compare
both sides multiplied by 10,000; a move into or out of a bucket is judged unrounded; and
shortfall payment and reconciliation are sequential (the insurance seat, then the fee seat,
market 0 first), not pro rata.

| Function | File | Rounds | Remainder goes to | Bound | Pinned by |
| --- | --- | --- | --- | --- | --- |
| `bps_ceil` | `math.rs` | up, against the payer | the receiver | under 1 atom; the base of the fee, lock, penalty and gap rows | `spot_rules::s5_the_taker_pays_the_fee_rounded_up_to_the_fee_seat_and_the_maker_pays_nothing` |
| `taker_fee` | `orders.rs` | the fee of each fill, up | the fee seat and the insurance seat | under 1 atom a fill; quoting in small orders raises the taker's fill count, capped by the step limit of a call, and costs the taker, never the venue | `spot_rules::s3_6_a_bid_that_can_take_needs_one_atom_per_step_above_its_lock_for_per_fill_fee_rounding`, `rounding_sinks::a_taker_who_takes_ten_lots_one_at_a_time_pays_the_rounding_of_each_to_the_house`, `rounding_sinks::no_slicing_of_a_trade_pays_its_taker_or_maker_any_rounding` |
| `split_fee` | `orders.rs` | the insurance part, down | the fee seat | under 1 atom a fill; a 1 atom fee gives the insurance seat nothing | `venue_rules::s5_a_perp_fee_is_split_and_a_spot_fee_goes_wholly_to_the_fee_seat` |
| `bid_lock` | `math.rs` | the lock, up | nobody: the unused lock returns | none | `spot_rules::s5_a_bid_locks_notional_plus_the_taker_fee_and_an_ask_locks_its_lots` |
| `settle_spot_maker` | `orders.rs` | the remaining lock, up | stays locked until the order ends, then returns to the maker | none | `spot_rules::s5_buyer_fill_as_maker_releases_the_reserved_amount_and_pays_only_the_notional` |
| `fill_premium` | `orders.rs` | the clamp width, toward zero | the side that would pay funding | up to 1 atom a lot narrower; no gain from splitting a fill | `perp_rules::s7_the_step_is_the_premium_clamped_per_fill_and_scaled_down_by_open_interest` |
| `index_step` | `funding.rs` | toward zero, the rest carried | nothing is lost | none | `perp_rules::s7_the_step_is_clamped_at_the_mark_of_the_update_and_the_carry_keeps_the_rest`, `funding_carry_identity::an_interval_adds_its_step_to_the_carry_and_moves_the_index_by_the_whole_atoms` |
| `funding_rate_micro_bp` | `funding_rate.rs` | the rate, toward zero | the paying side | under 1 micro basis point a step | `funding_rate::the_rate_rounds_toward_zero_on_both_signs` |
| `hourly_rate_micro_bp` | `funding_rate.rs` | an eighth of the rate, toward zero | the paying side | under 1 micro basis point an hour | `funding_rate::an_hour_charges_an_eighth_rounded_toward_zero` |
| `hourly_index_step` | `funding_rate.rs` | toward zero, the rest carried | nothing is lost | under 1/65,536 atom a lot a step, carried | `funding_rate::a_step_loses_nothing_and_never_moves_farther_than_the_rate`, `funding_rate::the_part_of_a_step_below_one_atom_stays_in_the_carry` |
| `priced_step` | `funding_clock.rs` | the average net lots, toward zero | the users' net side; the house seat bears it | under 1 lot of average skew a step; when the calls come does not change it | `funding_clock::a_call_five_hours_late_writes_the_five_steps_one_at_a_time_would_write`, `funding_carry_identity::rounding_the_users_average_position_toward_zero_leaves_the_remainder_with_their_net_side`, `funding_carry_identity::the_users_net_side_keeps_the_average_positions_remainder_whatever_the_schedule_of_settles` |
| `step_units`, `after_steps` | `funding_clock.rs` | toward zero, the rest carried | nothing is lost | none | `funding_clock::steps_in_closed_form_equal_steps_one_at_a_time`, `funding_carry_identity::steps_in_closed_form_add_their_units_to_the_carry_and_move_the_index_by_the_whole_atoms` |
| `settle_slot` | `margin.rs` | nothing: whole atoms | nothing to keep; each side pays `base * (index - checkpoint)` whenever it settles | none | `funding_carry_identity::what_the_longs_pay_the_short_receives_however_often_each_settles` |
| `round_up_to_atoms` | `margin.rs` | a requirement, up | the venue; a report only, the checks are unrounded | none | `perp_rules::s6_margin_helpers_round_up_to_a_whole_atom` |
| `distributable` | `vault_account.rs` | a requirement, up | the vault seat, against withdrawing holders | under 1 atom a close | `rounding_sinks::a_vault_pays_withdrawals_down_to_its_initial_margin_and_not_one_atom_past_it` |
| `guarded_initial_margin` | `session.rs` | up | the venue | under 1 atom a check | `session::initial_margin_rounds_up_and_the_guard_adds_to_the_rate` |
| `WithdrawalPrice::valued_at` | `margin.rs` | the gap edge, against the position | the venue | under 1 atom a lot; a valuation only | `frozen_withdrawals::a_frozen_short_is_valued_at_the_upper_edge_of_its_groups_planned_gap` |
| `observed_mark` | `price.rs` | down | none: a price, not a transfer, and longs and shorts meet at one mark | under 1 atom a lot | `price_source::a_positive_scale_multiplies_and_a_negative_one_divides` |
| `gap_bps` | `price.rs` | down | none: the recorded gap is the smaller one, and the move limit is judged unrounded | under 1 basis point | `rounding_sinks::a_print_a_fraction_of_a_basis_point_past_the_move_limit_opens_an_incident_recording_the_limit` |
| `penalty` | `liquidation.rs` | the full penalty a lot, up; a capped one, the target's equity over its lots, down | the liquidator and the insurance seat; what a cap leaves of the equity goes to the insurance seat, so no slicing pays a liquidator more | under 1 atom a lot, each lot taken once | `liquidation_rounding::a_capped_penalty_pays_the_same_per_lot_however_the_position_is_sliced` |
| `lots_that_restore_margin` | `liquidation.rs` | lots, up | the liquidator, paid by the target | under 1 extra lot a restoration | `venue_rules::s8_3_a_liquidation_takes_no_more_than_restores_maintenance_margin` |
| `to_insurance` | `liquidation.rs` | the insurance share of a penalty, up | the insurance seat | under 1 atom a call; slicing a position into small calls never rounds it away | `liquidation_rounding::single_lot_calls_still_pay_the_insurance_seat_its_share_of_the_penalty`, `liquidation_rounding::no_slicing_pays_a_liquidator_more_or_the_insurance_seat_less_than_one_call` |
| `bankruptcy_price` | `liquidation.rs` | the deficit a lot, down, against the target | the target's shortfall: the house never pays more than the deficit | under one atom a lot, once a house take | `loss::the_bankruptcy_price_rounds_against_the_target_so_the_house_never_pays_more_than_the_deficit`, `rounding_sinks::a_deficit_under_one_atom_a_lot_is_taken_by_the_house_at_the_mark_and_paid_by_insurance`, `rounding_sinks::the_house_and_insurance_pay_exactly_a_bankrupt_targets_deficit_and_its_rounding_leaves_the_target_nothing` |
| `house_first` | `liquidation.rs` | lots, down | the house stays at maintenance; the keeper takes the rest | under 1 lot | `loss::the_house_takes_no_more_than_keeps_it_at_maintenance_and_the_keeper_takes_the_rest` |
| `group_room` | `loss.rs` | down | the insurance fund | under 1 atom, recomputed from totals so it does not add up | `loss::the_group_room_is_the_share_of_the_fund_before_its_spend_less_what_the_group_spent` |
| `allowance` | `sizing.rs` | down | a stricter limit | none | the arithmetic fuzz target only |
| `Exposure::loss` | `sizing.rs` | up | a stricter limit | none | `sizing::group_losses_agree_with_a_plain_sum` |
| `margin_deficit` | `sizing.rs` | steps, up, at least one extra | a stricter margin rule | none | `sizing::the_margin_rule_agrees_with_the_plain_figures` |
| `ExitRecord::entitlement` | `exits.rs` | lots, down, on the running total | the position stays open | under 1 lot an exit, not adding up | `rounding_sinks::a_quarter_share_of_four_one_lot_fills_arms_the_lot_that_one_fill_of_four_arms` |
| `attach_exits` | `exits.rs` | the lots an exit covers, down | no exit is made for a share under 1 lot | under 1 lot an exit | `rounding_sinks::what_an_order_opens_as_it_is_placed_and_what_it_opens_resting_count_as_one_total` |
| `default_worst` | `exits.rs` | onto the tick, looser for the owner on both sides | whoever fills the fired order | under 1 tick a lot, once a fired exit | `exits::a_take_profit_fires_only_once_the_mark_reaches_its_trigger_from_its_own_side`, `exits::a_shorts_take_profit_fires_only_once_the_mark_falls_to_its_trigger`, and the unit tests at the end of src/exits.rs |
| `checked_exit` | `exits.rs` | the reach, down | a stricter refusal | none | `rounding_sinks::an_exit_trigger_is_within_reach_exactly_when_its_distance_is_at_most_eight_tenths_of_the_mark` |
| `clip_worst` | `triggers/fire.rs` | inward | the owner of the record | none | `triggers::the_plan_is_clipped_to_the_bands_and_raised_to_a_minimum_only_for_the_whole_position` |
| `smallest_order` | `triggers/fire.rs` | lots, up | a stricter minimum; a whole-position order is raised to it | at most 1 lot | `triggers::the_plan_is_clipped_to_the_bands_and_raised_to_a_minimum_only_for_the_whole_position` |
| `allowed` | `shared_fill.rs` | the fill interval, down at the top and up at the bottom | the maker stays at initial margin | under 1 lot a fill | `shared_fill::the_interval_matches_a_scan_of_every_size_on_small_cases` |
| `Vault::settle` | `vault.rs` | shares minted, down | the holders already in | under one share's value a depositor a seal; a deposit that mints nothing is refunded | `vault::a_deposit_of_1999_atoms_at_1000_atoms_a_share_mints_one_share`, `rounding_sinks::splitting_a_deposit_over_holders_mints_no_more_than_one_request`, `vault_account::rounding_goes_against_the_caller_and_the_price_never_falls_at_a_close` |
| `Vault::settle` | `vault.rs` | atoms paid, down | the holders who stay | under 1 atom a holder a seal; a payment of nothing returns the shares | `vault::a_withdrawal_pays_rounding_down_and_burns_its_shares`, `rounding_sinks::splitting_a_withdrawal_over_holders_pays_no_more_than_one_request` |
| `Vault::pricing` | `vault.rs` | the total owed, down | none: each payment is floored, so their sum stays within it | none | the vault fuzz target only |
| `Vault::holder_value` | `vault.rs` | down | a depositor may pass the holder cap by under 1 atom at request time; the seal checks it exactly | under 1 atom | `rounding_sinks::a_holder_cap_passed_only_by_the_rounded_down_holder_value_is_refunded_whole_at_the_close`, `rounding_sinks::no_close_mints_a_holder_past_its_cap_at_the_closing_price` |

### Where rounding can favour whoever triggers it

1. **The full penalty, rounded up a lot** (the liquidator). Under 1 atom a lot, and a lot is
   taken once; material only on a market with a small mark a lot (a mark of 101 at 100
   basis points charges 2 atoms, not 1.01).
2. **The restoring size, rounded up** (the liquidator). One extra lot, once.
3. **The default worst price, onto the tick** (a maker who also fires the exit). Under 1
   tick a lot a fired exit, larger than an atom on a coarse tick.
4. **Funding, toward zero** (whoever pays at that step; anyone may call the update). Under
   1/65,536 atom a lot a step, and calling more often adds no steps.
5. **The holder cap, read on a floored value** (a depositor). Under 1 atom, and the seal
   checks it exactly.

Slicing a liquidation into small calls no longer pays: the insurance share rounds up and
what a capped penalty leaves goes to the insurance seat (`to_insurance`, `penalty`). The
bankruptcy price rounds against the target, so the house never pays more than the deficit.

## The money table

The test world (`World` in `crates/engine/tests/common/mod.rs`) checks this table after
every call. Each seat holds, per asset, its collateral plus, per position, its quote less
the funding it has not settled; each spot token counts available plus locked. That is what
the custody invariant sums. The classes:

- Actor: the trader seat the call acts for, the taker, the liquidator, or the seat a
  deposit pays into or a withdrawal pays out of.
- Named: the other trader seats the call names, the makers of an order's fills, a
  liquidation's target, or the seats a cover or a sweep reads.
- Others: every other trader seat.
- FeeSeat and Insurance: the two reserved seats.
- Outside: the tokens outside custody. A deposit debits it and a withdrawal credits it.

After a call, every class that lost money must be one the row may debit, every class that
gained must be one it may credit, debits equal credits for each asset, and the recorded
shortfall moved only as the row allows. A refused call moves nothing.

| Instruction | May debit | May credit | Recorded shortfall |
| --- | --- | --- | --- |
| `take_seat` | none | none | kept |
| `close_seat` | none | none | kept |
| `deposit` | Outside | Actor, FeeSeat, Insurance | kept |
| `withdraw` | Actor | Outside | kept |
| `place_order_under` | Actor, Named | Actor, Named, FeeSeat, Insurance | kept |
| `cancel_order` | none | none | kept |
| `cancel_all` | none | none | kept |
| `set_seat_access` | none | none | kept |
| `set_market_access` | none | none | kept |
| `update_funding` | Others | Others | kept |
| `liquidate` | Actor, Named, FeeSeat, Insurance | Actor, Named, Insurance | may rise |
| `liquidate_range` | Actor, Named, FeeSeat, Insurance | Actor, Named, Insurance | may rise |
| `cover_shortfall` | FeeSeat, Insurance | Named | may fall |
| `cover_shortfall_range` | FeeSeat, Insurance | Named | may fall |
| `reconcile_shortfall` | none | none | may fall |
| `resume_market` | none | none | kept |
| `move_fees_to_insurance` | FeeSeat | Insurance | kept |
| `collect_fees` | FeeSeat | Outside | kept |
| `publish_price` | none | none | kept |
| `reset_price` | none | none | kept |
| `sync_source` | none | none | kept |

What a global sum cannot see and this table can: a cover paid to a seat it does not name, a
liquidation that touches a bystander, a fee collected out of the insurance seat, or a call
that should move nothing moving the recorded shortfall.

## Naming regression tests

A test that pins a fixed bug names the behaviour it pins, for example
`a_capped_penalty_pays_the_same_per_lot_however_the_position_is_sliced`. It never names
where the bug came from: no ticket or report number, no tool and no person, in the test
name, the file name or the comment above it. The comment says what would break; the commit
that adds the test says where it came from.

## Largest gaps

1. **Funding index update** (`update_funding`): no fuzz target and no differential test.
   Settling a position at an index is compared with the model, the update that moves the
   index is not.
2. **Liquidation** (`liquidate`): the differential tests leave out the worst-price check,
   the target's resting orders and the insurance seat's share of the penalty, and
   `lots_that_restore_margin` and `penalty` have no Kani harness.
3. **Fees and locks** have no Lean tie: the matching model has neither, so `bid_lock`, the
   fee per fill and the release of locks rest on examples and the second Rust model. The
   split of a fee and the rounding of a share have Kani harnesses.
4. **Wind-down**: the Lean differential compares settlements on one market of cross-margin
   seats that stay solvent. Debts, isolated buckets and the start's refusals rest on
   examples and the fuzz target.
5. **Shortfall bookkeeping** (`reconcile_shortfall`, `reconcile_shortfall_named`,
   `scan_shortfall`, `apply_sweep`): no fuzz target, and only `reconcile_shortfall` is
   compared with the model.
6. **Range and account-wide liquidation without metering** (`liquidate_range`,
   `liquidate_accounts`): neither is fuzzed.
7. **Custody counts** (`Meter`): examples and one property, no fuzz and no model.
8. **Vault cash** (`VaultState`): no fuzz target. The fee moves (`collect_fees`,
   `move_fees_to_insurance`) rest on examples, random histories and the money table.
9. **Trigger firing** (`fire_triggers`): one test file, no fuzz and no model.
