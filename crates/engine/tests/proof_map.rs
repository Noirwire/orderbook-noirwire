//! The proof map, `docs/proof-map.md`, held against the tree. Every money function of the
//! engine has a row or a written reason, every row names functions that exist, every test,
//! fuzz target, Kani harness and Lean theorem a row names exists, and the money table the
//! test world checks after every call is the table the map shows.
//!
//! This checks that a decision was made for each function, not that its tests are good.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn engine_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn map_text() -> String {
    read(&engine_dir().join("../../docs/proof-map.md"))
}

/// One markdown table of the map, with the heading it sits under.
struct Table {
    heading: String,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn column(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|cell| cell == name)
    }

    fn has(&self, names: &[&str]) -> bool {
        names.iter().all(|name| self.column(name).is_some())
    }
}

fn tables(text: &str) -> Vec<Table> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut heading = String::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        if line.starts_with('#') {
            heading = line.trim_start_matches('#').trim().to_string();
        }
        let opens = line.starts_with('|') && lines.get(at + 1).is_some_and(|next| is_rule(next));
        if !opens {
            at += 1;
            continue;
        }
        let header = cells(line);
        let mut rows = Vec::new();
        at += 2;
        while at < lines.len() && lines[at].starts_with('|') {
            rows.push(cells(lines[at]));
            at += 1;
        }
        found.push(Table {
            heading: heading.clone(),
            header,
            rows,
        });
    }
    found
}

fn is_rule(line: &str) -> bool {
    line.starts_with('|') && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner
        .replace("\\|", "\u{0}")
        .split('|')
        .map(|cell| cell.replace('\u{0}', "|").trim().to_string())
        .collect()
}

/// A name in backticks. One the word "pending" stands right before is a file that will
/// hold the check, not one that holds it now.
struct Reference {
    text: String,
    pending: bool,
}

fn references(cell: &str) -> Vec<Reference> {
    let mut found = Vec::new();
    let mut rest = cell;
    while let Some(open) = rest.find('`') {
        let before = rest[..open].trim_end().to_lowercase();
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else {
            break;
        };
        found.push(Reference {
            text: after[..close].to_string(),
            pending: before.ends_with("pending"),
        });
        rest = &after[close + 1..];
    }
    found
}

/// A function defined in `crates/engine/src`, with the type of the `impl` block it sits
/// in, if any.
struct SourceFn {
    file: String,
    owner: Option<String>,
    name: String,
    public: bool,
    signature: String,
}

impl SourceFn {
    fn key(&self) -> (String, String) {
        let name = match &self.owner {
            Some(owner) => format!("{owner}::{}", self.name),
            None => self.name.clone(),
        };
        (self.file.clone(), name)
    }
}

fn source_fns() -> Vec<SourceFn> {
    let src = engine_dir().join("src");
    let mut files = Vec::new();
    collect_rust_files(&src, &mut files);
    files.sort();
    let mut found = Vec::new();
    for path in files {
        let file = path
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        found.extend(parse_source(&file, &read(&path)));
    }
    found
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn parse_source(file: &str, text: &str) -> Vec<SourceFn> {
    let lines: Vec<&str> = text.lines().collect();
    let mut owner: Option<String> = None;
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let top_level = !line.is_empty() && trimmed.len() == line.len();
        let keeps_owner = trimmed.starts_with('#')
            || trimmed.starts_with("//")
            || trimmed == "where"
            || trimmed == "{";
        if top_level && !keeps_owner {
            owner = trimmed.strip_prefix("impl").map(impl_owner);
        }
        let Some((public, name)) = fn_name(trimmed) else {
            continue;
        };
        let end = lines[at..]
            .iter()
            .position(|l| l.contains('{') || l.trim_end().ends_with(';'))
            .map_or(lines.len(), |offset| at + offset + 1);
        found.push(SourceFn {
            file: file.to_string(),
            owner: if top_level { None } else { owner.clone() },
            name,
            public,
            signature: lines[at..end].join(" "),
        });
    }
    found
}

/// The type an `impl` line is for: `impl<'a> Cursor<'a> {` and `impl Iterator for Lists<'_> {`
/// give `Cursor` and `Lists`.
fn impl_owner(rest: &str) -> String {
    let mut rest = rest.trim_start();
    if rest.starts_with('<') {
        let mut depth = 0;
        for (at, c) in rest.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        rest = &rest[at + 1..];
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let target = rest.rsplit(" for ").next().unwrap_or(rest).trim_start();
    target
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

/// Whether a line defines a function, whether it is `pub` to the whole crate's users, and
/// its name.
fn fn_name(trimmed: &str) -> Option<(bool, String)> {
    let mut rest = trimmed;
    let mut public = false;
    loop {
        if let Some(after) = rest.strip_prefix("pub ") {
            public = true;
            rest = after;
        } else if let Some(after) = ["pub(crate) ", "pub(super) ", "const ", "unsafe "]
            .iter()
            .find_map(|prefix| rest.strip_prefix(prefix))
        {
            rest = after;
        } else {
            break;
        }
    }
    let name: String = rest
        .strip_prefix("fn ")?
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some((public, name))
}

/// The state a free `pub fn` must take by `&mut` to count as moving money: balances,
/// positions, the book, open interest, recorded shortfall, funding, wind-down, the pool,
/// vault shares and the custody meter.
const MONEY_STATE: [&str; 9] = [
    "LedgerMut",
    "MarketMut",
    "MarketParams",
    "OverflowStore",
    "Meter",
    "FundingClock",
    "BookHeader",
    "WindDown",
    "Vault",
];

/// The types whose `pub fn`s taking `&mut self` count as moving money, by file.
const MONEY_OWNERS: [(&str, &str); 6] = [
    ("vault.rs", "Vault"),
    ("vault_account.rs", "VaultState"),
    ("inbox.rs", "Inbox"),
    ("inbox.rs", "Cursor"),
    ("meter.rs", "Meter"),
    ("migration.rs", "Census"),
];

fn takes_mut(signature: &str, ty: &str) -> bool {
    ["mut ", "mut ["].iter().any(|prefix| {
        let wanted = format!("{prefix}{ty}");
        signature.match_indices(&wanted).any(|(at, _)| {
            let next = signature[at + wanted.len()..].chars().next();
            !next.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
    })
}

fn moves_money(function: &SourceFn) -> bool {
    if !function.public {
        return false;
    }
    match &function.owner {
        None => MONEY_STATE
            .iter()
            .any(|ty| takes_mut(&function.signature, ty)),
        Some(owner) => {
            MONEY_OWNERS.contains(&(function.file.as_str(), owner.as_str()))
                && function.signature.contains("&mut self")
        }
    }
}

fn function_exists(functions: &[SourceFn], file: &str, name: &str) -> bool {
    let (owner, bare) = match name.split_once("::") {
        Some((owner, bare)) => (Some(owner), bare),
        None => (None, name),
    };
    functions.iter().any(|f| {
        f.file == file && f.name == bare && owner.is_none_or(|o| f.owner.as_deref() == Some(o))
    })
}

fn file_defines_fn(path: &Path, name: &str) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let wanted = format!("fn {name}");
    text.match_indices(&wanted).any(|(at, _)| {
        let next = text[at + wanted.len()..].chars().next();
        matches!(next, Some('(') | Some('<'))
    })
}

fn lean_file_states(path: &Path, theorem: &str) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    text.lines().any(|line| {
        let line = line.trim_start();
        ["theorem ", "lemma "].iter().any(|keyword| {
            line.strip_prefix(keyword)
                .and_then(|rest| rest.strip_prefix(theorem))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '(', ':', '{']))
        })
    })
}

/// What is wrong with one reference of a test, fuzz, Lean or Kani column.
fn reference_problem(column: &str, reference: &Reference) -> Option<String> {
    let text = reference.text.as_str();
    if reference.pending {
        let names_a_file = text.ends_with(".rs") || text.ends_with(".lean");
        return (!names_a_file).then(|| format!("pending `{text}` names no file"));
    }
    let engine = engine_dir();
    let test_exists = |name: &str| {
        let (file, test) = match name.split_once("::") {
            Some((file, test)) => (file, Some(test)),
            None => (name, None),
        };
        let path = engine.join("tests").join(format!("{file}.rs"));
        match test {
            Some(test) => file_defines_fn(&path, test),
            None => path.is_file(),
        }
    };
    let exists = match column {
        "Tests" | "Pinned by" => test_exists(text),
        "Fuzz" => engine
            .join("fuzz/fuzz_targets")
            .join(format!("{text}.rs"))
            .is_file(),
        "Lean" => match text.split_once(".lean::") {
            Some((module, theorem)) => {
                let path = engine.join(format!("../../lean/NoirWire/{module}.lean"));
                lean_file_states(&path, theorem)
            }
            None => test_exists(text),
        },
        "Kani" => match text.split_once("::") {
            Some((file, harness)) => file_defines_fn(&engine.join(file), harness),
            None => false,
        },
        _ => return None,
    };
    (!exists).then(|| format!("{column} `{text}` does not exist"))
}

const REFERENCE_COLUMNS: [&str; 5] = ["Tests", "Pinned by", "Fuzz", "Lean", "Kani"];

/// A table whose rows are the money functions, one row a decision about what checks them.
fn is_entry_table(table: &Table) -> bool {
    table.has(&["Function", "File", "Tests"])
}

/// The table of functions the collection rule finds that move no money.
fn is_reason_table(table: &Table) -> bool {
    table.has(&["Function", "File", "Why"])
}

fn row_functions(table: &Table, row: &[String]) -> (String, Vec<String>) {
    let file = table
        .column("File")
        .and_then(|at| references(&row[at]).into_iter().next())
        .map(|reference| reference.text)
        .unwrap_or_default();
    let names = table
        .column("Function")
        .map(|at| references(&row[at]).into_iter().map(|r| r.text).collect())
        .unwrap_or_default();
    (file, names)
}

#[test]
fn every_money_function_has_a_row_or_a_reason() {
    let map = tables(&map_text());
    let mut entered = BTreeSet::new();
    for table in map
        .iter()
        .filter(|t| is_entry_table(t) || is_reason_table(t))
    {
        for row in &table.rows {
            let (file, names) = row_functions(table, row);
            for name in names {
                entered.insert((file.clone(), name));
            }
        }
    }
    let missing: Vec<String> = source_fns()
        .iter()
        .filter(|function| moves_money(function))
        .map(SourceFn::key)
        .filter(|key| !entered.contains(key))
        .map(|(file, name)| format!("{file}: {name}"))
        .collect();
    assert!(
        missing.is_empty(),
        "money functions with no row and no reason in docs/proof-map.md:\n{}",
        missing.join("\n")
    );
}

#[test]
fn every_function_the_map_names_exists() {
    let functions = source_fns();
    let mut problems = Vec::new();
    for table in tables(&map_text()) {
        if !table.has(&["Function", "File"]) {
            continue;
        }
        for row in &table.rows {
            let (file, names) = row_functions(&table, row);
            if names.is_empty() {
                problems.push(format!("{}: a row names no function", table.heading));
            }
            for name in names {
                if !function_exists(&functions, &file, &name) {
                    problems.push(format!("{}: `{name}` is not in `{file}`", table.heading));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_test_harness_and_theorem_the_map_names_exists() {
    let mut problems = Vec::new();
    for table in tables(&map_text()) {
        for row in &table.rows {
            let mut named = 0;
            for column in REFERENCE_COLUMNS {
                let Some(at) = table.column(column) else {
                    continue;
                };
                for reference in references(&row[at]) {
                    named += 1;
                    if let Some(problem) = reference_problem(column, &reference) {
                        problems.push(format!("{}: {problem}", table.heading));
                    }
                }
            }
            let first = row.first().cloned().unwrap_or_default();
            if is_entry_table(&table) && named == 0 {
                problems.push(format!(
                    "{}: {first} names nothing that checks it",
                    table.heading
                ));
            }
            let reason = table.column("Why").map(|at| row[at].as_str());
            if is_reason_table(&table) && reason.is_some_and(|why| why.is_empty()) {
                problems.push(format!("{}: {first} gives no reason", table.heading));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '`')
        .collect::<String>()
        .to_lowercase()
}

fn class_list(classes: &[MoneyClass]) -> Vec<String> {
    classes
        .iter()
        .map(|class| normalized(&format!("{class:?}")))
        .collect()
}

fn cell_list(cell: &str) -> Vec<String> {
    if normalized(cell) == "none" {
        return Vec::new();
    }
    cell.split(',').map(normalized).collect()
}

#[test]
fn the_money_table_in_the_map_is_the_one_the_test_world_checks() {
    let map = tables(&map_text());
    let table = map
        .iter()
        .find(|t| {
            t.has(&[
                "Instruction",
                "May debit",
                "May credit",
                "Recorded shortfall",
            ])
        })
        .expect("docs/proof-map.md has a money table");
    let column = |name| table.column(name).unwrap();
    let in_map: Vec<_> = table
        .rows
        .iter()
        .map(|row| {
            (
                normalized(&row[column("Instruction")]),
                cell_list(&row[column("May debit")]),
                cell_list(&row[column("May credit")]),
                normalized(&row[column("Recorded shortfall")]),
            )
        })
        .collect();
    let in_code: Vec<_> = MONEY_TABLE
        .iter()
        .map(|rule| {
            (
                rule.call.to_string(),
                class_list(rule.debit),
                class_list(rule.credit),
                normalized(&format!("{:?}", rule.record)),
            )
        })
        .collect();
    assert_eq!(in_map, in_code);
    let functions = source_fns();
    for rule in MONEY_TABLE.iter() {
        let engine_call = functions.iter().any(|f| f.public && f.name == rule.call);
        assert!(engine_call, "`{}` is no engine function", rule.call);
    }
}

#[test]
#[should_panic(expected = "deposit credited Others")]
fn a_deposit_paid_into_a_seat_it_does_not_name_is_caught() {
    let mut w = World::new(6, 4);
    let named = w.open();
    let bystander = w.open();
    let before = w.money_held();
    w.seats[bystander as usize].collateral += 5;
    w.custody_collateral += 5;
    w.check_money_moves("deposit", &Parties::actor(named), before.as_ref());
}

#[test]
#[should_panic(expected = "collect_fees debited Insurance")]
fn fees_collected_out_of_the_insurance_seat_are_caught() {
    let mut w = World::new(6, 4);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 100).unwrap();
    let before = w.money_held();
    w.seats[INSURANCE_SEAT as usize].collateral -= 40;
    w.custody_collateral -= 40;
    w.check_money_moves("collect_fees", &Parties::none(), before.as_ref());
}

#[test]
#[should_panic(expected = "deposit moved the recorded shortfall")]
fn a_deposit_that_lowers_a_recorded_shortfall_is_caught() {
    let (mut w, m) = perp_world(perp_params(0));
    w.markets[m].params.uncovered_shortfall = 7;
    let seat = w.open();
    let before = w.money_held();
    w.markets[m].params.uncovered_shortfall = 0;
    w.check_money_moves("deposit", &Parties::actor(seat), before.as_ref());
}

#[test]
fn a_liquidation_that_keeps_to_its_row_passes_the_money_check() {
    let (mut w, m) = perp_world(perp_params(0));
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let long = funded(&mut w, 120);
    let short = funded(&mut w, 10_000);
    let keeper = funded(&mut w, 10_000);
    buy_from(&mut w, m, long, short, MARK, 1);
    w.set_price(m, 900);
    let before = w.money_held();
    let outcome = w.liquidate(m, keeper, long, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    let parties = Parties {
        actor: Some(keeper),
        named: NamedSeats::Seats(vec![long]),
    };
    w.check_money_moves("liquidate", &parties, before.as_ref());
}
