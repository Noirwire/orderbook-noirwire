//! Which phase of the live data's layout each instruction runs in.
//!
//! `Exchange::layout` names the layout of the data the program keeps. An exchange the
//! earlier build made is `LAYOUT_V2`: its seats hold the bytes that build wrote, and some
//! of those bytes mean something else now. It becomes `LAYOUT_V3` only through
//! `activate_layout`, which is the one point of no return: until then this build writes
//! nothing the earlier build would misread, so redeploying that build is a safe abort.
//!
//! The rule for a `Gate::Both` instruction: before activation it writes only accounts that
//! did not exist then, or flags whose meaning did not change. Everything else is
//! `Gate::ActiveOnly`. `INSTRUCTION_GATES` is the one table, and every handler reads its own
//! row with `require_gate!`.

use anchor_lang::prelude::*;

use crate::errors::OrderbookError;
use crate::state::{Exchange, LAYOUT_M4, LAYOUT_V2, LAYOUT_V3, LAYOUT_V4};

/// The layouts an instruction may run under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Before and after activation.
    Both,
    /// Before activation, after it and under the next layout: the operator's calls that
    /// write only the exchange's own fields or its delegation.
    Always,
    /// After activation only: the current layout, and no other.
    ActiveOnly,
    /// The current layout and the next one.
    ActiveOrNext,
    /// The next layout only: the `_v4` instructions.
    NextOnly,
    /// Before activation only: the migration instructions.
    PreActivationOnly,
    /// After activation, and under the next layout unless it acts on a trigger book,
    /// which the next layout has none of; an instruction acting on a trigger book also
    /// runs before activation. The handler says which case it is: `require_gate!` takes a
    /// third argument for it, and every other call site counts as not a trigger book.
    ActiveOrTriggerBook,
    /// While the exchange is frozen for its move to the next layout only: the move's own
    /// steps.
    Frozen,
}

/// Every instruction of the program and the layouts it runs under.
pub const INSTRUCTION_GATES: &[(&str, Gate)] = &[
    ("initialize_exchange", Gate::Both),
    ("update_exchange", Gate::ActiveOrNext),
    ("set_paused", Gate::Always),
    ("propose_admin", Gate::Always),
    ("accept_admin", Gate::Always),
    ("register_token", Gate::ActiveOnly),
    ("delegate_exchange", Gate::Always),
    ("undelegate_exchange", Gate::Always),
    ("withdraw_exchange", Gate::ActiveOrNext),
    ("create_ledger", Gate::ActiveOnly),
    ("finalize_ledger", Gate::ActiveOnly),
    ("release_empty_seats", Gate::ActiveOnly),
    ("create_market_v2", Gate::ActiveOnly),
    ("grow_account", Gate::ActiveOrTriggerBook),
    ("extend_ledger", Gate::ActiveOnly),
    ("create_trigger_book", Gate::Both),
    ("finalize_trigger_book", Gate::Both),
    ("finalize_market", Gate::ActiveOrNext),
    ("update_market_v2", Gate::ActiveOnly),
    ("open_trader", Gate::ActiveOnly),
    ("open_trader_signed", Gate::ActiveOnly),
    ("set_order_keys", Gate::ActiveOnly),
    ("set_order_keys_signed", Gate::ActiveOnly),
    ("close_trader", Gate::ActiveOnly),
    ("deposit", Gate::ActiveOnly),
    ("withdraw", Gate::ActiveOnly),
    ("withdraw_by_key", Gate::ActiveOnly),
    ("place_order", Gate::ActiveOnly),
    ("cancel_order", Gate::ActiveOnly),
    ("cancel_all", Gate::ActiveOnly),
    ("sync_view", Gate::ActiveOnly),
    ("liquidate", Gate::ActiveOnly),
    ("liquidate_range", Gate::ActiveOnly),
    ("set_trigger", Gate::ActiveOnly),
    ("cancel_trigger", Gate::ActiveOnly),
    ("fire_triggers", Gate::ActiveOnly),
    ("sweep_triggers", Gate::ActiveOnly),
    ("sync_price", Gate::ActiveOnly),
    ("sync_quote", Gate::ActiveOrNext),
    ("set_price_source_v2", Gate::ActiveOnly),
    ("set_quote_source_v2", Gate::ActiveOrNext),
    ("publish_price", Gate::ActiveOnly),
    ("reset_price", Gate::ActiveOnly),
    ("cover_shortfall", Gate::ActiveOnly),
    ("cover_shortfall_range", Gate::ActiveOnly),
    ("reconcile_shortfall", Gate::ActiveOnly),
    ("transfer_between_balances", Gate::ActiveOnly),
    ("extend_compute", Gate::Always),
    ("resume_market", Gate::Both),
    ("move_fees_to_insurance", Gate::ActiveOnly),
    ("collect_fees", Gate::ActiveOnly),
    ("update_funding", Gate::ActiveOnly),
    ("schedule_funding", Gate::ActiveOnly),
    ("restrict_market", Gate::Both),
    ("fund_insurance", Gate::ActiveOnly),
    ("close_unused_trader", Gate::ActiveOnly),
    ("set_market_access", Gate::ActiveOnly),
    ("set_seat_access", Gate::ActiveOnly),
    ("scan_seat_layout", Gate::PreActivationOnly),
    ("activate_layout", Gate::PreActivationOnly),
    ("dev_activate_v4", Gate::ActiveOnly),
    ("create_market_v4", Gate::NextOnly),
    ("publish_price_v4", Gate::NextOnly),
    ("place_order_v4", Gate::NextOnly),
    ("sync_price_v4", Gate::NextOnly),
    ("set_price_source_v4", Gate::NextOnly),
    ("reset_price_v4", Gate::NextOnly),
    ("resume_market_v4", Gate::NextOnly),
    ("restrict_market_v4", Gate::NextOnly),
    ("cancel_order_v4", Gate::NextOnly),
    ("cancel_all_v4", Gate::NextOnly),
    ("withdraw_v4", Gate::NextOnly),
    ("withdraw_by_key_v4", Gate::NextOnly),
    ("set_features_v4", Gate::NextOnly),
    ("liquidate_v4", Gate::NextOnly),
    ("liquidate_range_v4", Gate::NextOnly),
    ("cover_shortfall_v4", Gate::NextOnly),
    ("cover_shortfall_range_v4", Gate::NextOnly),
    ("reconcile_shortfall_v4", Gate::NextOnly),
    ("reconcile_shortfall_range_v4", Gate::NextOnly),
    ("fund_insurance_v4", Gate::NextOnly),
    ("move_fees_to_insurance_v4", Gate::NextOnly),
    ("collect_fees_v4", Gate::NextOnly),
    ("update_funding_v4", Gate::NextOnly),
    ("schedule_funding_v4", Gate::NextOnly),
    ("open_trader_v4", Gate::NextOnly),
    ("open_trader_signed_v4", Gate::NextOnly),
    ("deposit_v4", Gate::NextOnly),
    ("set_order_keys_v4", Gate::NextOnly),
    ("set_order_keys_signed_v4", Gate::NextOnly),
    ("sync_view_v4", Gate::NextOnly),
    ("transfer_between_balances_v4", Gate::NextOnly),
    ("close_trader_v4", Gate::NextOnly),
    ("release_empty_seats_v4", Gate::NextOnly),
    ("update_market_v4", Gate::NextOnly),
    ("set_market_access_v4", Gate::NextOnly),
    ("dev_create_risk_page_v4", Gate::NextOnly),
    ("set_seat_access_v4", Gate::NextOnly),
    ("add_pool_page_v4", Gate::NextOnly),
    ("grow_pool_page_v4", Gate::NextOnly),
    ("publish_pool_supply_v4", Gate::NextOnly),
    ("dev_sidecar_v4", Gate::NextOnly),
    ("dev_pool_reserve_v4", Gate::NextOnly),
    ("add_heap_v4", Gate::NextOnly),
    ("grow_heap_v4", Gate::NextOnly),
    ("set_trigger_v4", Gate::NextOnly),
    ("fire_triggers_v4", Gate::NextOnly),
    ("cancel_trigger_v4", Gate::NextOnly),
    ("replace_trigger_v4", Gate::NextOnly),
    ("list_exits_v4", Gate::NextOnly),
    ("cancel_exits_v4", Gate::NextOnly),
    ("reap_exits_v4", Gate::NextOnly),
    ("audit_heap_v4", Gate::NextOnly),
    ("attach_market_ext_v4", Gate::NextOnly),
    ("set_session_v4", Gate::NextOnly),
    ("set_session_authority_v4", Gate::NextOnly),
    ("set_margin_mode_v4", Gate::NextOnly),
    ("move_isolated_v4", Gate::NextOnly),
    ("vault_init_v4", Gate::NextOnly),
    ("vault_bootstrap_v4", Gate::NextOnly),
    ("vault_set_mode_v4", Gate::NextOnly),
    ("vault_allow_v4", Gate::NextOnly),
    ("vault_set_bot_v4", Gate::NextOnly),
    ("vault_set_limits_v4", Gate::NextOnly),
    ("vault_request_deposit_v4", Gate::NextOnly),
    ("vault_cancel_deposit_v4", Gate::NextOnly),
    ("vault_request_withdraw_v4", Gate::NextOnly),
    ("vault_close_epoch_v4", Gate::NextOnly),
    ("vault_claim_v4", Gate::NextOnly),
    ("enable_shared_budget_v4", Gate::NextOnly),
    ("close_budget_v4", Gate::NextOnly),
    ("place_shared_order_v4", Gate::NextOnly),
    ("vault_place_v4", Gate::NextOnly),
    ("vault_cancel_v4", Gate::NextOnly),
    ("reconcile_scan_v4", Gate::NextOnly),
    ("reconcile_apply_v4", Gate::NextOnly),
    ("dev_meter_v4", Gate::NextOnly),
    ("set_custody_cap_v4", Gate::NextOnly),
    ("init_inbox", Gate::Always),
    ("configure_inbox", Gate::Always),
    ("base_deposit", Gate::Always),
    ("ack_inbox", Gate::Always),
    ("sweep_inbox", Gate::Always),
    ("refund_deposit", Gate::Always),
    ("inbox_credit_v4", Gate::NextOnly),
    ("acknowledge_sweep_v4", Gate::NextOnly),
    ("set_inbox_mode_v4", Gate::NextOnly),
    ("dev_cursor_v4", Gate::NextOnly),
    ("inbox_skip_v4", Gate::NextOnly),
    ("inbox_claim_v4", Gate::NextOnly),
    ("credit_claim_v4", Gate::NextOnly),
    ("refund_claim_v4", Gate::NextOnly),
    ("add_claim_book_v4", Gate::NextOnly),
    ("grow_claim_book_v4", Gate::NextOnly),
    ("close_claim_book_v4", Gate::NextOnly),
    ("dev_claim_book_v4", Gate::NextOnly),
    ("update_market_ext_v4", Gate::NextOnly),
    ("set_sizing_v4", Gate::NextOnly),
    ("set_loss_settings_v4", Gate::NextOnly),
    ("clear_insurance_spent_v4", Gate::NextOnly),
    ("liquidate_accounts_v4", Gate::NextOnly),
    ("start_wind_down_v4", Gate::NextOnly),
    ("settle_wound_down_v4", Gate::NextOnly),
    ("settle_wound_down_range_v4", Gate::NextOnly),
    ("freeze_v4", Gate::ActiveOnly),
    ("abort_migration_v4", Gate::Frozen),
    ("close_moved_account_v4", Gate::ActiveOnly),
    ("migrate_root_v4", Gate::Frozen),
    ("migrate_risk_page_v4", Gate::Frozen),
    ("migrate_pool_page_v4", Gate::Frozen),
    ("migrate_sidecar_v4", Gate::Frozen),
    ("migrate_heap_v4", Gate::Frozen),
    ("migrate_market_ext_v4", Gate::Frozen),
    ("count_seats_v4", Gate::Frozen),
    ("migrate_meter_v4", Gate::Frozen),
    ("activate_layout_v4", Gate::Frozen),
    ("clear_triggers_v4", Gate::Frozen),
];

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut at = 0;
    while at < a.len() {
        if a[at] != b[at] {
            return false;
        }
        at += 1;
    }
    true
}

/// The row of `INSTRUCTION_GATES` for `name`. Evaluated at compile time by `require_gate!`,
/// so a handler naming an instruction the table lacks does not build.
pub const fn gate_of(name: &str) -> Gate {
    let mut at = 0;
    while at < INSTRUCTION_GATES.len() {
        if same(INSTRUCTION_GATES[at].0, name) {
            return INSTRUCTION_GATES[at].1;
        }
        at += 1;
    }
    panic!("the instruction is missing from INSTRUCTION_GATES")
}

/// Refuses unless the exchange's layout is one the named instruction runs under.
macro_rules! require_gate {
    ($exchange:expr, $name:literal) => {{
        const GATE: $crate::layout::Gate = $crate::layout::gate_of($name);
        $exchange.require_layout(GATE, false)
    }};
    ($exchange:expr, $name:literal, $trigger_book:expr) => {{
        const GATE: $crate::layout::Gate = $crate::layout::gate_of($name);
        $exchange.require_layout(GATE, $trigger_book)
    }};
}
pub(crate) use require_gate;

impl Exchange {
    /// Whether the layout is the one before activation.
    pub fn is_pre_activation(&self) -> bool {
        self.layout == LAYOUT_V2
    }

    /// Whether the layout is the active one.
    pub fn is_active(&self) -> bool {
        self.layout == LAYOUT_V3
    }

    /// Whether the layout is the next one.
    pub fn is_next(&self) -> bool {
        self.layout == LAYOUT_V4
    }

    /// Whether the exchange is frozen for its move to the next layout.
    pub fn is_frozen(&self) -> bool {
        self.layout == LAYOUT_M4
    }

    /// Refuses with `LayoutNotActive` when `gate` needs a layout the exchange does not
    /// have, and with `LayoutAlreadyActive` when `gate` is for the current layout or the
    /// migration and the exchange has moved on. A layout that is none of them refuses
    /// everything. `trigger_book` is whether the call acts on a trigger book, which only
    /// `Gate::ActiveOrTriggerBook` reads.
    pub fn require_layout(&self, gate: Gate, trigger_book: bool) -> Result<()> {
        let allowed = match gate {
            Gate::Both => self.is_pre_activation() || self.is_active(),
            Gate::Always => self.is_pre_activation() || self.is_active() || self.is_next(),
            Gate::ActiveOnly => {
                require!(!self.is_next(), OrderbookError::LayoutAlreadyActive);
                self.is_active()
            }
            Gate::ActiveOrNext => self.is_active() || self.is_next(),
            Gate::NextOnly => self.is_next(),
            Gate::ActiveOrTriggerBook => {
                self.is_active()
                    || (self.is_next() && !trigger_book)
                    || (trigger_book && self.is_pre_activation())
            }
            Gate::PreActivationOnly => {
                require!(
                    !self.is_active() && !self.is_next(),
                    OrderbookError::LayoutAlreadyActive
                );
                self.is_pre_activation()
            }
            Gate::Frozen => self.is_frozen(),
        };
        require!(allowed, OrderbookError::LayoutNotActive);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const SOURCES: &[&str] = &[
        include_str!("instructions/access.rs"),
        include_str!("instructions/exchange.rs"),
        include_str!("instructions/funding.rs"),
        include_str!("instructions/oracle.rs"),
        include_str!("instructions/price_source.rs"),
        include_str!("instructions/setup.rs"),
        include_str!("instructions/trader.rs"),
        include_str!("instructions/trading.rs"),
        include_str!("instructions/treasury.rs"),
        include_str!("instructions/triggers.rs"),
        include_str!("instructions/migration.rs"),
        include_str!("instructions/v4_exits.rs"),
        include_str!("instructions/v4_features.rs"),
        include_str!("instructions/v4_funding.rs"),
        include_str!("instructions/v4_liquidation.rs"),
        include_str!("instructions/v4_markets.rs"),
        include_str!("instructions/v4_pool.rs"),
        include_str!("instructions/v4_prices.rs"),
        include_str!("instructions/v4_seats.rs"),
        include_str!("instructions/v4_settings.rs"),
        include_str!("instructions/v4_sizing.rs"),
        include_str!("instructions/v4_loss.rs"),
        include_str!("instructions/v4_trading.rs"),
        include_str!("instructions/v4_treasury.rs"),
        include_str!("instructions/v4_triggers.rs"),
        include_str!("instructions/v4_shared.rs"),
        include_str!("instructions/v4_vault.rs"),
        include_str!("instructions/v4_inbox.rs"),
        include_str!("instructions/v4_reconcile.rs"),
        include_str!("instructions/v4_sessions.rs"),
        include_str!("instructions/v4_migration.rs"),
        include_str!("instructions/v4_attached_exits.rs"),
        include_str!("instructions/v4_margin.rs"),
        include_str!("instructions/v4_deposit_claims.rs"),
        include_str!("instructions/v4_wind_down.rs"),
    ];

    /// `text` after the first `{ ... }` block it opens, nested braces included and braces
    /// inside string literals not counted. An item that ends in `;` before any `{` is
    /// skipped to its end. Empty when a block never closes.
    fn after_block(text: &str) -> &str {
        let open = match (text.find('{'), text.find(';')) {
            (Some(open), Some(end)) if end > open => open,
            (Some(open), None) => open,
            (_, Some(end)) => return &text[end + 1..],
            (None, None) => return "",
        };
        let mut depth = 0usize;
        let (mut quoted, mut escaped) = (false, false);
        for (at, ch) in text.char_indices().skip_while(|(at, _)| *at < open) {
            if quoted {
                match (escaped, ch) {
                    (true, _) => escaped = false,
                    (false, '\\') => escaped = true,
                    (false, '"') => quoted = false,
                    _ => {}
                }
                continue;
            }
            match ch {
                '"' => quoted = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &text[at + 1..];
                    }
                }
                _ => {}
            }
        }
        ""
    }

    /// `source` as the compiler sees it outside tests: without `//` comments (doc comments
    /// included) and without items marked `#[cfg(test)]`.
    fn production(source: &str) -> String {
        let text = source
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let mut kept = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find("#[cfg(test)]") {
            kept.push_str(&rest[..at]);
            rest = after_block(&rest[at + "#[cfg(test)]".len()..]);
        }
        kept.push_str(rest);
        kept
    }

    /// Every instruction `lib.rs` declares in its `#[program]` module, with the handler
    /// function it calls.
    fn declared() -> Vec<(String, String)> {
        let program = production(include_str!("lib.rs"));
        let module = program
            .split("pub mod noirwire_orderbook")
            .nth(1)
            .unwrap_or_default();
        module
            .split("pub fn ")
            .skip(1)
            .filter_map(|declaration| {
                let name = declaration.split(['(', '<']).next()?;
                let handler = declaration.split("instructions::").nth(1)?;
                Some((name.to_owned(), handler.split('(').next()?.to_owned()))
            })
            .collect()
    }

    /// The body of the free function `handler`, braces excluded, in the production code of
    /// the instruction modules.
    fn handler_body(handler: &str) -> Option<String> {
        body_of_first(&[format!("pub fn {handler}("), format!("pub fn {handler}<")])
    }

    /// The body of the first function of the production sources that opens with one of
    /// `markers`.
    fn body_of_first(markers: &[String]) -> Option<String> {
        SOURCES.iter().find_map(|source| {
            let code = production(source);
            let at = markers.iter().find_map(|marker| code.find(marker))?;
            let rest = &code[at..];
            let open = rest.find('{')?;
            let tail = after_block(&rest[open..]);
            let end = rest.len() - tail.len() - 1;
            Some(rest.get(open + 1..end)?.to_owned())
        })
    }

    /// The body of the function a handler hands the time to, named as the handler without
    /// its `_v4` (`update_market_ext_v4` runs `update_market_ext` at `now`), when `body`
    /// calls it.
    fn timed_body(handler: &str, body: &str) -> Option<String> {
        let stem = handler.strip_suffix("_v4")?;
        if !body.contains(&format!("{stem}(")) {
            return None;
        }
        body_of_first(&[format!("pub(crate) fn {stem}(")])
    }

    /// The statements a handler may run before its gate: they bind the accounts, take its
    /// arguments apart, or read the exchange's own bytes to learn the layout. None of
    /// them writes anything or calls out.
    fn only_bindings(preamble: &str) -> bool {
        const BINDINGS: [&str; 4] = [
            "letaccounts=&ctx.accounts",
            "letaccounts=&mutctx.accounts",
            "letaccounts=ctx.accounts",
            "letstored=stored_exchange(&accounts.exchange)?",
        ];
        preamble
            .split(';')
            .map(|statement| statement.split_whitespace().collect::<String>())
            .filter(|statement| !statement.is_empty())
            .all(|statement| {
                BINDINGS.contains(&statement.as_str())
                    || (statement.starts_with("letLiquidationInput{")
                        && statement.ends_with("}=request"))
                    || (statement.starts_with("letTransferInput{")
                        && statement.ends_with("}=transfer"))
            })
    }

    /// Whether the body of `instruction`'s handler opens with a `require_gate!` for its own
    /// row, whose result is propagated, before anything but `only_bindings`.
    fn gated_first(instruction: &str, body: &str) -> core::result::Result<(), String> {
        let call = "require_gate!(";
        let at = body.find(call).ok_or("it has no require_gate!")?;
        if !only_bindings(&body[..at]) {
            return Err(format!("something runs before the gate: {}", &body[..at]));
        }
        let args = &body[at + call.len()..];
        let mut depth = 1usize;
        let close = args
            .char_indices()
            .find(|(_, ch)| {
                match ch {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .map(|(close, _)| close)
            .ok_or("the call never closes")?;
        let named = args[..close].split(',').nth(1).map(str::trim);
        if named != Some(format!("\"{instruction}\"").as_str()) {
            return Err(format!("the gate names {named:?}, not its own row"));
        }
        if !args[close + 1..].trim_start().starts_with("?;") {
            return Err("the gate's result is not propagated with `?;`".to_owned());
        }
        Ok(())
    }

    #[test]
    fn every_instruction_of_the_program_has_exactly_one_row_in_the_table() {
        let declared: BTreeSet<String> = declared().into_iter().map(|(name, _)| name).collect();
        assert!(declared.len() > 50, "the lib.rs parse found {declared:?}");
        let rows: Vec<&str> = INSTRUCTION_GATES.iter().map(|(name, _)| *name).collect();
        let unique: BTreeSet<&str> = rows.iter().copied().collect();
        assert_eq!(rows.len(), unique.len(), "a row is listed twice");
        for name in &declared {
            assert!(
                unique.contains(name.as_str()),
                "{name} has no row in INSTRUCTION_GATES"
            );
        }
        for name in &unique {
            assert!(
                declared.contains(*name),
                "{name} is in INSTRUCTION_GATES but not in lib.rs"
            );
        }
    }

    /// The instructions with no exchange account to read the layout from: one creates the
    /// exchange, one takes no account at all and writes nothing, and the deposit inbox's
    /// calls run on Solana while the exchange lives in the rollup.
    const WITHOUT_AN_EXCHANGE: [&str; 8] = [
        "initialize_exchange",
        "extend_compute",
        "init_inbox",
        "configure_inbox",
        "base_deposit",
        "ack_inbox",
        "sweep_inbox",
        "refund_deposit",
    ];

    #[test]
    fn every_handler_with_an_exchange_opens_with_the_gate_of_its_own_row() {
        let mut checked = 0;
        for (name, handler) in declared() {
            if WITHOUT_AN_EXCHANGE.contains(&name.as_str()) {
                continue;
            }
            let body = handler_body(&handler)
                .unwrap_or_else(|| panic!("no handler `{handler}` for {name}"));
            if let Err(why) = gated_first(&name, &body) {
                panic!("{name} ({handler}): {why}");
            }
            checked += 1;
        }
        assert_eq!(checked, INSTRUCTION_GATES.len() - WITHOUT_AN_EXCHANGE.len());
    }

    #[test]
    fn the_gate_check_rejects_a_comment_a_late_gate_another_row_and_a_dropped_result() {
        let good = "let accounts = &ctx.accounts; require_gate!(accounts.exchange, \"deposit\")?; work()?;";
        assert_eq!(gated_first("deposit", good), Ok(()));
        let commented = production("// require_gate!(x, \"deposit\")?;\nwork()?;");
        assert!(gated_first("deposit", &commented).is_err(), "a comment");
        let late = "work()?; require_gate!(x, \"deposit\")?;";
        assert!(gated_first("deposit", late).is_err(), "after other work");
        let copied = "require_gate!(x, \"withdraw\")?;";
        assert!(gated_first("deposit", copied).is_err(), "another row");
        let dropped = "require_gate!(x, \"deposit\"); work()?;";
        assert!(gated_first("deposit", dropped).is_err(), "no `?`");
        let in_a_test = production("#[cfg(test)]\nmod tests {\n    fn t() { require_gate!(x, \"deposit\")?; }\n}\nfn real() { work()?; }");
        assert!(gated_first("deposit", &in_a_test).is_err(), "a test module");
        let third = "require_gate!(x, \"grow_account\", kind == 3)?;";
        assert_eq!(gated_first("grow_account", third), Ok(()));
    }

    /// The calls into the rollup's account program that go through the magic program.
    const MAGIC_CALLS: [&str; 6] = [
        "ephemeral::create",
        "ephemeral::grow",
        "ephemeral::seal",
        "ephemeral::reserve_for_owner",
        "ephemeral::close",
        "ephemeral::close_permission",
    ];

    /// The free functions of `code` with their text, which runs to the next one.
    fn functions(code: &str) -> Vec<(String, String)> {
        let mut starts: Vec<(usize, usize)> = ["\npub fn ", "\npub(crate) fn ", "\nfn "]
            .iter()
            .flat_map(|prefix| code.match_indices(prefix).map(|(at, _)| (at, prefix.len())))
            .collect();
        starts.sort_unstable();
        starts
            .iter()
            .enumerate()
            .map(|(index, (at, prefix))| {
                let end = starts.get(index + 1).map_or(code.len(), |(next, _)| *next);
                let text = &code[at + prefix..end];
                let name = text
                    .chars()
                    .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                    .collect();
                (name, text.to_owned())
            })
            .collect()
    }

    /// Every handler that creates, grows, seals or closes an account through the rollup,
    /// directly or through a function of its module, with the accounts struct it takes.
    fn magic_handlers(code: &str) -> Vec<(String, String)> {
        let functions = functions(code);
        let mut using: BTreeSet<&str> = functions
            .iter()
            .filter(|(_, text)| MAGIC_CALLS.iter().any(|call| text.contains(call)))
            .map(|(name, _)| name.as_str())
            .collect();
        loop {
            let calling: Vec<&str> = functions
                .iter()
                .filter(|(name, text)| {
                    !using.contains(name.as_str())
                        && using
                            .iter()
                            .any(|callee| text.contains(&format!("{callee}(")))
                })
                .map(|(name, _)| name.as_str())
                .collect();
            if calling.is_empty() {
                break;
            }
            using.extend(calling);
        }
        functions
            .iter()
            .filter(|(name, _)| using.contains(name.as_str()))
            .filter_map(|(name, text)| {
                let context = text.split("Context<").nth(1)?.split('>').next()?;
                Some((name.clone(), context.to_owned()))
            })
            .collect()
    }

    #[test]
    fn every_accounts_struct_whose_handler_calls_into_the_rollup_names_the_magic_program() {
        let mut checked = 0;
        for source in SOURCES {
            let code = production(source);
            for (handler, context) in magic_handlers(&code) {
                let header = format!("pub struct {context}<'info>");
                let at = code
                    .find(&header)
                    .unwrap_or_else(|| panic!("{handler}: no struct {context}"));
                let rest = &code[at..];
                let block = &rest[..rest.len() - after_block(rest).len()];
                assert!(
                    block.contains("pub magic_program:") && block.contains("MAGIC_PROGRAM_ID"),
                    "{handler} calls into the rollup but {context} does not name the magic \
                     program at its fixed address"
                );
                checked += 1;
            }
        }
        assert!(checked >= 10, "only {checked} handlers were found");
    }

    /// The calls that create an account, in the rollup or on Solana.
    const CREATE_CALLS: [&str; 3] = [
        "ephemeral::create",
        "create_account",
        "create_sized_account",
    ];

    /// What may open a line that declares a function, free or a method.
    const FUNCTION_OPENINGS: [&str; 6] = [
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "const fn ",
        "pub const fn ",
        "pub(crate) const fn ",
    ];

    /// Every function of `code`, free or a method at any indentation, with its text, which
    /// runs to the next one.
    fn every_function(code: &str) -> Vec<(String, String)> {
        let mut starts = Vec::new();
        let mut offset = 0;
        for line in code.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if let Some(rest) = FUNCTION_OPENINGS
                .iter()
                .find_map(|opening| trimmed.strip_prefix(opening))
            {
                starts.push(offset + line.len() - rest.len());
            }
            offset += line.len();
        }
        starts
            .iter()
            .enumerate()
            .map(|(index, at)| {
                let end = starts.get(index + 1).copied().unwrap_or(code.len());
                let text = &code[*at..end];
                let name = text
                    .chars()
                    .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                    .collect();
                (name, text.to_owned())
            })
            .collect()
    }

    /// Whether `text` calls a function named `callee`: the name, not the tail of a longer
    /// one, then its arguments or its type arguments.
    fn calls(text: &str, callee: &str) -> bool {
        text.match_indices(callee).any(|(at, _)| {
            let joined = text[..at]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
            let after = &text[at + callee.len()..];
            !joined && (after.starts_with('(') || after.starts_with("::<"))
        })
    }

    /// The names of every function of the instruction modules that creates an account,
    /// directly or through any function of those modules it calls.
    fn creating_functions() -> BTreeSet<String> {
        let functions: Vec<(String, String)> = SOURCES
            .iter()
            .flat_map(|source| every_function(&production(source)))
            .collect();
        let mut creating: BTreeSet<String> = functions
            .iter()
            .filter(|(_, text)| CREATE_CALLS.iter().any(|call| text.contains(call)))
            .map(|(name, _)| name.clone())
            .collect();
        loop {
            let calling: Vec<String> = functions
                .iter()
                .filter(|(name, text)| {
                    !creating.contains(name) && creating.iter().any(|callee| calls(text, callee))
                })
                .map(|(name, _)| name.clone())
                .collect();
            if calling.is_empty() {
                return creating;
            }
            creating.extend(calling);
        }
    }

    #[test]
    fn no_call_on_the_deposit_route_creates_an_account() {
        let creating = creating_functions();
        for known in ["dev_cursor_v4", "open_trader_v4", "init_inbox"] {
            assert!(
                creating.contains(known),
                "the scan no longer sees that {known} creates an account"
            );
        }
        let handlers = declared();
        for name in [
            "inbox_credit_v4",
            "inbox_claim_v4",
            "inbox_skip_v4",
            "credit_claim_v4",
            "refund_claim_v4",
        ] {
            let (_, handler) = handlers
                .iter()
                .find(|(declared, _)| declared == name)
                .unwrap_or_else(|| panic!("{name} is not declared"));
            assert!(
                handler_body(handler).is_some(),
                "no handler `{handler}` for {name}"
            );
            assert!(
                !creating.contains(handler),
                "{name} creates an account, at an address anyone can fund first on Solana"
            );
        }
    }

    #[test]
    fn the_phase_before_activation_runs_only_what_writes_no_seat_or_price_data() {
        let before: Vec<&str> = INSTRUCTION_GATES
            .iter()
            .filter(|(_, gate)| exchange(LAYOUT_V2).require_layout(*gate, true).is_ok())
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(
            before,
            [
                "initialize_exchange",
                "set_paused",
                "propose_admin",
                "accept_admin",
                "delegate_exchange",
                "undelegate_exchange",
                "grow_account",
                "create_trigger_book",
                "finalize_trigger_book",
                "extend_compute",
                "resume_market",
                "restrict_market",
                "scan_seat_layout",
                "activate_layout",
                "init_inbox",
                "configure_inbox",
                "base_deposit",
                "ack_inbox",
                "sweep_inbox",
                "refund_deposit",
            ]
        );
    }

    fn exchange(layout: u32) -> Exchange {
        crate::state::test_exchange(layout)
    }

    #[test]
    fn a_gate_admits_the_layouts_it_names_and_refuses_the_rest_with_the_matching_error() {
        let before = exchange(LAYOUT_V2);
        let active = exchange(LAYOUT_V3);
        let unknown = exchange(0);
        let not_active = error!(OrderbookError::LayoutNotActive);
        let already = error!(OrderbookError::LayoutAlreadyActive);

        for trigger_book in [false, true] {
            assert!(before.require_layout(Gate::Both, trigger_book).is_ok());
            assert!(active.require_layout(Gate::Both, trigger_book).is_ok());
            assert_eq!(
                unknown
                    .require_layout(Gate::Both, trigger_book)
                    .unwrap_err(),
                not_active
            );

            assert_eq!(
                before
                    .require_layout(Gate::ActiveOnly, trigger_book)
                    .unwrap_err(),
                not_active
            );
            assert!(active
                .require_layout(Gate::ActiveOnly, trigger_book)
                .is_ok());
            assert_eq!(
                unknown
                    .require_layout(Gate::ActiveOnly, trigger_book)
                    .unwrap_err(),
                not_active
            );

            assert!(before
                .require_layout(Gate::PreActivationOnly, trigger_book)
                .is_ok());
            assert_eq!(
                active
                    .require_layout(Gate::PreActivationOnly, trigger_book)
                    .unwrap_err(),
                already
            );
            assert_eq!(
                unknown
                    .require_layout(Gate::PreActivationOnly, trigger_book)
                    .unwrap_err(),
                not_active
            );
        }
    }

    #[test]
    fn a_trigger_book_call_runs_before_activation_and_every_other_call_of_its_row_does_not() {
        let (before, active, unknown) = (exchange(LAYOUT_V2), exchange(LAYOUT_V3), exchange(0));
        let gate = Gate::ActiveOrTriggerBook;
        assert!(before.require_layout(gate, true).is_ok());
        assert!(active.require_layout(gate, true).is_ok());
        assert!(active.require_layout(gate, false).is_ok());
        assert_eq!(
            before.require_layout(gate, false).unwrap_err(),
            error!(OrderbookError::LayoutNotActive)
        );
        assert_eq!(
            unknown.require_layout(gate, true).unwrap_err(),
            error!(OrderbookError::LayoutNotActive)
        );
    }

    #[test]
    fn the_next_layout_runs_its_own_instructions_and_the_shared_ones_and_refuses_the_current_ones()
    {
        let (before, active, next, unknown) = (
            exchange(LAYOUT_V2),
            exchange(LAYOUT_V3),
            exchange(LAYOUT_V4),
            exchange(0),
        );
        let not_active = error!(OrderbookError::LayoutNotActive);
        let already = error!(OrderbookError::LayoutAlreadyActive);
        for trigger_book in [false, true] {
            let admits = |gate: Gate| {
                [&before, &active, &next, &unknown]
                    .map(|exchange| exchange.require_layout(gate, trigger_book).is_ok())
            };
            assert_eq!(admits(Gate::NextOnly), [false, false, true, false]);
            assert_eq!(admits(Gate::Always), [true, true, true, false]);
            assert_eq!(admits(Gate::ActiveOrNext), [false, true, true, false]);
            assert_eq!(admits(Gate::ActiveOnly), [false, true, false, false]);
            assert_eq!(
                next.require_layout(Gate::ActiveOnly, trigger_book)
                    .unwrap_err(),
                already
            );
            assert_eq!(
                next.require_layout(Gate::PreActivationOnly, trigger_book)
                    .unwrap_err(),
                already
            );
            assert_eq!(
                active
                    .require_layout(Gate::NextOnly, trigger_book)
                    .unwrap_err(),
                not_active
            );
        }
        let grow = Gate::ActiveOrTriggerBook;
        assert!(next.require_layout(grow, false).is_ok());
        assert_eq!(next.require_layout(grow, true).unwrap_err(), not_active);
    }

    /// The operator's calls and the layouts each runs under, before activation, after it,
    /// on the next layout and on a layout that is none of them. `move_fees_to_insurance`
    /// moves balance between two seats of the current layout's ledger, so it stays on the
    /// current layout; the next layout has its own, `move_fees_to_insurance_v4`.
    const OPERATOR_CALLS: [(&str, [bool; 4]); 10] = [
        ("set_paused", [true, true, true, false]),
        ("propose_admin", [true, true, true, false]),
        ("accept_admin", [true, true, true, false]),
        ("delegate_exchange", [true, true, true, false]),
        ("undelegate_exchange", [true, true, true, false]),
        ("update_exchange", [false, true, true, false]),
        ("withdraw_exchange", [false, true, true, false]),
        ("sync_quote", [false, true, true, false]),
        ("set_quote_source_v2", [false, true, true, false]),
        ("move_fees_to_insurance", [false, true, false, false]),
    ];

    #[test]
    fn the_operators_calls_run_on_the_next_layout_except_the_one_that_moves_seat_balance() {
        let layouts = [
            exchange(LAYOUT_V2),
            exchange(LAYOUT_V3),
            exchange(LAYOUT_V4),
            exchange(0),
        ];
        for (name, expected) in OPERATOR_CALLS {
            let gate = gate_of(name);
            let admits = layouts
                .each_ref()
                .map(|exchange| exchange.require_layout(gate, false).is_ok());
            assert_eq!(admits, expected, "{name}");
        }
    }

    /// The instructions that run under the next layout and set the market's risk row in
    /// the same instruction, each by one of the calls that write a row.
    const REWRITES_THE_ROW: [&str; 27] = [
        "liquidate_accounts_v4",
        "create_market_v4",
        "publish_price_v4",
        "place_order_v4",
        "sync_price_v4",
        "set_price_source_v4",
        "reset_price_v4",
        "resume_market_v4",
        "restrict_market_v4",
        "liquidate_v4",
        "liquidate_range_v4",
        "cover_shortfall_v4",
        "cover_shortfall_range_v4",
        "reconcile_shortfall_v4",
        "reconcile_shortfall_range_v4",
        "update_funding_v4",
        "update_market_v4",
        "fire_triggers_v4",
        "place_shared_order_v4",
        "attach_market_ext_v4",
        "set_session_v4",
        "reconcile_apply_v4",
        "vault_place_v4",
        "update_market_ext_v4",
        "start_wind_down_v4",
        "settle_wound_down_v4",
        "settle_wound_down_range_v4",
    ];

    /// The instructions that run under the next layout and write no field a risk row
    /// mirrors (the mark and its time, the shortfall, the funding index, the price age,
    /// the margin ratios, the kind, the status, the health, the open interest cap and the
    /// liquidation penalty), and why.
    const CHANGES_NO_MIRRORED_FIELD: [(&str, &str); 88] = [
        (
            "finalize_market",
            "it marks the market's accounts ready and sets the book header's market id and \
             funding clock and the exchange's perp mask, and the row was written when the \
             market was created",
        ),
        (
            "grow_account",
            "it only appends zero bytes to an account that is not ready, and the row is \
             written from accounts that are",
        ),
        (
            "set_paused",
            "it writes the exchange's pause flag and its record of changes, which no row holds",
        ),
        (
            "propose_admin",
            "it writes the exchange's pending admin, which no row holds",
        ),
        (
            "accept_admin",
            "it writes the exchange's admin and pending admin, which no row holds",
        ),
        (
            "delegate_exchange",
            "it hands the exchange account to the rollup and writes no market account",
        ),
        (
            "undelegate_exchange",
            "it hands the exchange account back to Solana and writes no market account",
        ),
        (
            "update_exchange",
            "it writes the exchange's gate key, oracle key, step limit and seat limits, which \
             no row holds",
        ),
        (
            "withdraw_exchange",
            "it moves lamports out of the exchange account and writes no market account",
        ),
        (
            "sync_quote",
            "it writes the exchange's USDC guard, which no row holds",
        ),
        (
            "set_quote_source_v2",
            "it binds the exchange's USDC guard, which no row holds",
        ),
        (
            "cancel_order_v4",
            "it removes an order from a book side and frees the seat's locked balance; a row \
             mirrors only the market's settings, mark, health, status and the book header's \
             funding index",
        ),
        (
            "cancel_all_v4",
            "it removes a seat's orders from a book's sides and frees the seat's locked \
             balance; a row mirrors none of the book's orders or counts",
        ),
        (
            "withdraw_v4",
            "it reads the rows and debits the seat; no market account is written",
        ),
        (
            "withdraw_by_key_v4",
            "it reads the rows and debits the seat; no market account is written",
        ),
        (
            "set_features_v4",
            "it writes the root record's feature gates, which no row holds",
        ),
        (
            "fund_insurance_v4",
            "it credits the insurance seat and moves tokens into custody; no market account \
             is written",
        ),
        (
            "move_fees_to_insurance_v4",
            "it moves collateral from the fee seat to the insurance seat; no market account \
             is written",
        ),
        (
            "collect_fees_v4",
            "it reads the rows, debits the fee seat and pays out of custody; no market \
             account is written",
        ),
        (
            "schedule_funding_v4",
            "it hands the scheduler a task and writes no account of its own; each run of the \
             task is an update_funding_v4, which sets the row",
        ),
        (
            "open_trader_v4",
            "it creates a view and its permission and counts the exchange's daily seats; no \
             market account is read or written",
        ),
        (
            "open_trader_signed_v4",
            "it creates a view and its permission and counts the exchange's daily seats; no \
             market account is read or written",
        ),
        (
            "deposit_v4",
            "it credits a seat and moves tokens into custody; no market account is read or \
             written",
        ),
        (
            "set_order_keys_v4",
            "it writes the view's order keys and the seat's key epoch, which no row holds",
        ),
        (
            "set_order_keys_signed_v4",
            "it writes the view's order keys and nonce and the seat's key epoch, which no row \
             holds",
        ),
        (
            "sync_view_v4",
            "it reads the seat and one market's book into the view; no market account is \
             written",
        ),
        (
            "transfer_between_balances_v4",
            "it reads the rows and moves collateral between two balances of one seat; no \
             market account is written",
        ),
        (
            "close_trader_v4",
            "it puts an empty seat back on the free list and closes the view; no market \
             account is read or written",
        ),
        (
            "release_empty_seats_v4",
            "it puts empty seats back on the free list; no market account is read or written",
        ),
        (
            "set_market_access_v4",
            "it writes the market's maker and taker switches, which no row holds; an order \
             reads them from the market's own account",
        ),
        (
            "dev_create_risk_page_v4",
            "it creates a risk page with no row present; a market's row is first written by \
             create_market_v4",
        ),
        (
            "set_seat_access_v4",
            "it writes one seat's taker list and block, which no row holds; no market account \
             is read or written",
        ),
        (
            "add_pool_page_v4",
            "it creates an empty pool page; no market account is read or written",
        ),
        (
            "grow_pool_page_v4",
            "it adds free slots to a pool page; no market account is read or written",
        ),
        (
            "publish_pool_supply_v4",
            "it copies the pool pages' supply into the root record, which no row holds; no \
             market account is read or written",
        ),
        (
            "dev_sidecar_v4",
            "it creates or grows the sidecar and turns the pool on in the root record; no \
             market account is read or written",
        ),
        (
            "dev_pool_reserve_v4",
            "it writes one pool page's reserve; no market account is read or written",
        ),
        (
            "add_heap_v4",
            "it creates an empty trigger heap and publishes its capacity in the root record; \
             no market account is read or written",
        ),
        (
            "grow_heap_v4",
            "it adds free entries to a trigger heap and publishes its capacity in the root \
             record; no market account is read or written",
        ),
        (
            "set_trigger_v4",
            "it writes an exit record, the seat's sidecar row and the market's heap; it reads \
             the market's accounts for the mark and writes none of them",
        ),
        (
            "cancel_trigger_v4",
            "it releases an exit record, its place on the seat's sidecar row and its heap \
             entry; it reads the market's accounts to check the call and writes none of them",
        ),
        (
            "replace_trigger_v4",
            "it rewrites an exit record in its own slot and moves its heap entry; it reads \
             the market's accounts for the mark and writes none of them",
        ),
        (
            "list_exits_v4",
            "it copies the seat and its live exits on one market into the view; no market \
             account is written",
        ),
        (
            "cancel_exits_v4",
            "it releases a position's exit records, their places and their heap entries; it \
             reads the market's accounts to check the call and writes none of them",
        ),
        (
            "reap_exits_v4",
            "it releases exit records, their places on the seat's sidecar row and their heap \
             entries; it reads the book for the orders exits ride on and writes no market \
             account",
        ),
        (
            "audit_heap_v4",
            "it reads a trigger heap and pool pages and writes nothing",
        ),
        (
            "set_margin_mode_v4",
            "it writes one seat's margin mode and its sidecar row's bucket; no market account \
             is read or written",
        ),
        (
            "move_isolated_v4",
            "it moves money between one seat's collateral and its sidecar row's bucket; it \
             reads the risk pages to value the seat and writes none of them",
        ),
        (
            "vault_init_v4",
            "it creates the vault account and takes two ledger seats; no market account is \
             read or written",
        ),
        (
            "vault_bootstrap_v4",
            "it moves the operator's money to the vault seat; it reads the risk pages to \
             value the seat and writes none of them",
        ),
        (
            "vault_set_mode_v4",
            "it writes the vault's door, which no row holds",
        ),
        (
            "vault_allow_v4",
            "it writes one vault holder entry, which no row holds",
        ),
        (
            "vault_set_bot_v4",
            "it writes the vault's trading key, which no row holds",
        ),
        (
            "vault_set_limits_v4",
            "it writes the vault's limits, which no row holds",
        ),
        (
            "vault_request_deposit_v4",
            "it moves a holder's money to the vault's escrow seat; it reads the risk pages \
             to value the seat and writes none of them",
        ),
        (
            "vault_cancel_deposit_v4",
            "it writes one vault holder entry; no market account is read or written",
        ),
        (
            "vault_request_withdraw_v4",
            "it writes one vault holder entry; no market account is read or written",
        ),
        (
            "vault_close_epoch_v4",
            "it prices the vault's requests and moves money between its two seats; it reads \
             the risk pages to value the vault seat and writes none of them",
        ),
        (
            "vault_claim_v4",
            "it moves what a holder is owed from the escrow seat to its seat; no market \
             account is read or written",
        ),
        (
            "enable_shared_budget_v4",
            "it creates one seat's budget account; no market account is read or written",
        ),
        (
            "close_budget_v4",
            "it removes one seat's budget account; no market account is read or written",
        ),
        (
            "vault_cancel_v4",
            "it removes the vault seat's orders from a book's sides and frees the seat's \
             locked balance; a row mirrors none of the book's orders or counts",
        ),
        (
            "set_session_authority_v4",
            "it writes the root record's session authority, which no row holds",
        ),
        (
            "set_sizing_v4",
            "it writes the root record's sizing settings, which no row holds",
        ),
        (
            "set_loss_settings_v4",
            "it writes the root record's loss settings, which no row holds",
        ),
        (
            "clear_insurance_spent_v4",
            "it writes only the row's insurance spend and capped mark, which no market \
             account holds",
        ),
        ("extend_compute", "it takes no account and writes nothing"),
        (
            "reconcile_scan_v4",
            "it reads the rows and the seats and writes the meter's sweep and the ledger \
             header's sweep fields; no market account is written",
        ),
        (
            "dev_meter_v4",
            "it creates the custody meter; no market account is read or written",
        ),
        (
            "init_inbox",
            "it creates the deposit inbox on Solana; no market account is read or written",
        ),
        (
            "configure_inbox",
            "it writes the inbox's switch and minimum; no market account is read or written",
        ),
        (
            "base_deposit",
            "it records a deposit in the inbox and moves tokens into its vault; no market \
             account is read or written",
        ),
        (
            "ack_inbox",
            "it writes the inbox's record states; no market account is read or written",
        ),
        (
            "sweep_inbox",
            "it moves the vault's credited tokens to the inbox's sweep account; no market \
             account is read or written",
        ),
        (
            "refund_deposit",
            "it pays one parked record back to its depositor; no market account is read or \
             written",
        ),
        (
            "inbox_credit_v4",
            "it credits seats from the inbox and books the meter; no market account is read \
             or written",
        ),
        (
            "acknowledge_sweep_v4",
            "it writes the cursor's swept credit; no market account is read or written",
        ),
        (
            "set_inbox_mode_v4",
            "it writes the cursor's mode; no market account is read or written",
        ),
        (
            "dev_cursor_v4",
            "it creates the inbox cursor; no market account is read or written",
        ),
        (
            "set_custody_cap_v4",
            "it writes the meter's cap and stage; no market account is read or written",
        ),
        (
            "inbox_skip_v4",
            "it moves the inbox cursor past one record or to the ring's window; no market \
             account is read or written",
        ),
        (
            "inbox_claim_v4",
            "it moves one inbox record to its depositor's claim and books the meter; no \
             market account is read or written",
        ),
        (
            "credit_claim_v4",
            "it credits a deposit claim to its depositor's seat; no market account is read \
             or written",
        ),
        (
            "refund_claim_v4",
            "it pays a deposit claim back to its depositor; no market account is read or \
             written",
        ),
        (
            "add_claim_book_v4",
            "it creates the empty claim book; no market account is read or written",
        ),
        (
            "grow_claim_book_v4",
            "it adds free entries to the claim book; no market account is read or written",
        ),
        (
            "close_claim_book_v4",
            "it closes the empty claim book; no market account is read or written",
        ),
        (
            "dev_claim_book_v4",
            "it writes synthetic claim book entries and books them in the meter; no market \
             account is read or written",
        ),
    ];

    const ROW_WRITES: [&str; 4] = [
        "mirror_market(",
        "refresh_row(",
        "put_row(",
        "record_cover(",
    ];

    #[test]
    fn every_instruction_that_runs_on_the_next_layout_sets_the_risk_row_or_says_why_it_need_not() {
        let next = exchange(LAYOUT_V4);
        let running: BTreeSet<&str> = INSTRUCTION_GATES
            .iter()
            .filter(|(_, gate)| next.require_layout(*gate, false).is_ok())
            .map(|(name, _)| *name)
            .collect();
        let rewrites: BTreeSet<&str> = REWRITES_THE_ROW.into_iter().collect();
        let leaves: BTreeSet<&str> = CHANGES_NO_MIRRORED_FIELD
            .iter()
            .map(|(name, _)| *name)
            .collect();
        assert!(
            rewrites.is_disjoint(&leaves),
            "an instruction is on both lists"
        );
        let listed: BTreeSet<&str> = rewrites.union(&leaves).copied().collect();
        assert_eq!(
            running, listed,
            "an instruction that runs on the next layout is on neither list, or a listed one does not run on it"
        );
        for (name, why) in CHANGES_NO_MIRRORED_FIELD {
            assert!(!why.is_empty(), "{name} gives no reason");
        }
        let handlers = declared();
        for name in REWRITES_THE_ROW {
            let (_, handler) = handlers
                .iter()
                .find(|(declared, _)| declared == name)
                .unwrap_or_else(|| panic!("{name} is not declared"));
            let body = handler_body(handler).unwrap_or_else(|| panic!("no handler for {name}"));
            let timed = timed_body(handler, &body).unwrap_or_default();
            assert!(
                ROW_WRITES
                    .iter()
                    .any(|call| body.contains(call) || timed.contains(call)),
                "{name} is listed as setting the risk row but its handler never writes one"
            );
        }
    }

    #[test]
    fn only_the_next_layouts_own_instructions_run_on_it_alone() {
        let next: Vec<&str> = INSTRUCTION_GATES
            .iter()
            .filter(|(_, gate)| *gate == Gate::NextOnly)
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(
            next,
            [
                "create_market_v4",
                "publish_price_v4",
                "place_order_v4",
                "sync_price_v4",
                "set_price_source_v4",
                "reset_price_v4",
                "resume_market_v4",
                "restrict_market_v4",
                "cancel_order_v4",
                "cancel_all_v4",
                "withdraw_v4",
                "withdraw_by_key_v4",
                "set_features_v4",
                "liquidate_v4",
                "liquidate_range_v4",
                "cover_shortfall_v4",
                "cover_shortfall_range_v4",
                "reconcile_shortfall_v4",
                "reconcile_shortfall_range_v4",
                "fund_insurance_v4",
                "move_fees_to_insurance_v4",
                "collect_fees_v4",
                "update_funding_v4",
                "schedule_funding_v4",
                "open_trader_v4",
                "open_trader_signed_v4",
                "deposit_v4",
                "set_order_keys_v4",
                "set_order_keys_signed_v4",
                "sync_view_v4",
                "transfer_between_balances_v4",
                "close_trader_v4",
                "release_empty_seats_v4",
                "update_market_v4",
                "set_market_access_v4",
                "dev_create_risk_page_v4",
                "set_seat_access_v4",
                "add_pool_page_v4",
                "grow_pool_page_v4",
                "publish_pool_supply_v4",
                "dev_sidecar_v4",
                "dev_pool_reserve_v4",
                "add_heap_v4",
                "grow_heap_v4",
                "set_trigger_v4",
                "fire_triggers_v4",
                "cancel_trigger_v4",
                "replace_trigger_v4",
                "list_exits_v4",
                "cancel_exits_v4",
                "reap_exits_v4",
                "audit_heap_v4",
                "attach_market_ext_v4",
                "set_session_v4",
                "set_session_authority_v4",
                "set_margin_mode_v4",
                "move_isolated_v4",
                "vault_init_v4",
                "vault_bootstrap_v4",
                "vault_set_mode_v4",
                "vault_allow_v4",
                "vault_set_bot_v4",
                "vault_set_limits_v4",
                "vault_request_deposit_v4",
                "vault_cancel_deposit_v4",
                "vault_request_withdraw_v4",
                "vault_close_epoch_v4",
                "vault_claim_v4",
                "enable_shared_budget_v4",
                "close_budget_v4",
                "place_shared_order_v4",
                "vault_place_v4",
                "vault_cancel_v4",
                "reconcile_scan_v4",
                "reconcile_apply_v4",
                "dev_meter_v4",
                "set_custody_cap_v4",
                "inbox_credit_v4",
                "acknowledge_sweep_v4",
                "set_inbox_mode_v4",
                "dev_cursor_v4",
                "inbox_skip_v4",
                "inbox_claim_v4",
                "credit_claim_v4",
                "refund_claim_v4",
                "add_claim_book_v4",
                "grow_claim_book_v4",
                "close_claim_book_v4",
                "dev_claim_book_v4",
                "update_market_ext_v4",
                "set_sizing_v4",
                "set_loss_settings_v4",
                "clear_insurance_spent_v4",
                "liquidate_accounts_v4",
                "start_wind_down_v4",
                "settle_wound_down_v4",
                "settle_wound_down_range_v4",
            ]
        );
        assert!(INSTRUCTION_GATES
            .iter()
            .filter(|(name, _)| name.ends_with("_v4"))
            .all(|(name, gate)| *gate == Gate::NextOnly
                || *gate == Gate::Frozen
                || *name == "dev_activate_v4"
                || *name == "freeze_v4"
                || *name == "close_moved_account_v4"));
    }
}
