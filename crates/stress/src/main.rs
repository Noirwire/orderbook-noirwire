//! `noirwire-orderbook-stress <scenario|all> <seeds>`: runs each named scenario over the
//! seeds, `N` for seeds 0 to N - 1 or `A..B` for seeds A to B - 1, and prints one row a
//! scenario with the worst seed to replay. Money is in USDC.

use noirwire_orderbook_stress::launch::USDC;
use noirwire_orderbook_stress::{run, Report, Scenario};
use std::ops::Range;
use std::process::ExitCode;

const USAGE: &str = "usage: noirwire-orderbook-stress <scenario|all> <seeds: N or A..B>";

const COLUMNS: [(&str, &str, usize); 17] = [
    ("scenario", "", 18),
    ("seeds", "", 5),
    ("fills", "min", 6),
    ("liqs", "min", 5),
    ("liqs", "max", 5),
    ("short", "max", 5),
    ("house", "takes", 5),
    ("stuck", "max", 5),
    ("ins draw", "max", 9),
    ("ins end", "min", 9),
    ("house low", "min", 9),
    ("bad debt", "max", 9),
    ("unliq", "max", 9),
    ("recorded", "max", 9),
    ("funding", "bp/8h", 7),
    ("fails", "", 5),
    ("worst", "seed", 5),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(which), Some(seeds)) = (args.first(), args.get(1).and_then(|s| seeds_of(s))) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let scenarios: Vec<Scenario> = if which == "all" {
        Scenario::ALL.to_vec()
    } else if let Some(scenario) = Scenario::named(which) {
        vec![scenario]
    } else {
        let names: Vec<&str> = Scenario::ALL.iter().map(|s| s.name()).collect();
        eprintln!("{USAGE}\nscenarios: {}", names.join(", "));
        return ExitCode::FAILURE;
    };
    print_line(COLUMNS.map(|(title, _, _)| title.to_string()));
    print_line(COLUMNS.map(|(_, under, _)| under.to_string()));
    let mut failed = false;
    for scenario in scenarios {
        let reports: Vec<(u64, Report)> = seeds
            .clone()
            .map(|seed| (seed, run(scenario, seed)))
            .collect();
        failed |= print_row(scenario, &reports);
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn seeds_of(text: &str) -> Option<Range<u64>> {
    match text.split_once("..") {
        Some((start, end)) => Some(start.parse().ok()?..end.parse().ok()?),
        None => Some(0..text.parse().ok()?),
    }
    .filter(|range| !range.is_empty())
}

fn print_line(cells: [String; 17]) {
    let line: Vec<String> = cells
        .iter()
        .zip(COLUMNS)
        .enumerate()
        .map(|(at, (cell, (_, _, width)))| {
            if at == 0 {
                format!("{cell:<width$}")
            } else {
                format!("{cell:>width$}")
            }
        })
        .collect();
    println!("{}", line.join(" "));
}

/// The seed whose run cost the most: an invariant failure first, then the debt the
/// insurance seat did not pay or that is left unliquidated, then the insurance drawdown,
/// then the house's low.
fn worst_seed(reports: &[(u64, Report)]) -> u64 {
    reports
        .iter()
        .max_by_key(|(_, r)| {
            (
                r.invariant_failures > 0,
                r.bad_debt + r.unliquidated_debt,
                r.insurance_drawdown,
                -r.house_low,
            )
        })
        .map_or(0, |(seed, _)| *seed)
}

/// Prints the scenario's row, the seeds below its floor and each failing seed, and says
/// whether any seed failed.
fn print_row(scenario: Scenario, reports: &[(u64, Report)]) -> bool {
    let all = || reports.iter().map(|(_, report)| report);
    let most = |field: fn(&Report) -> i128| all().map(field).max().unwrap_or(0);
    let least = |field: fn(&Report) -> i128| all().map(field).min().unwrap_or(0);
    let funding = most(|r| r.peak_funding_micro_bp.into()) as f64 / 1e6;
    print_line([
        scenario.name().to_string(),
        reports.len().to_string(),
        least(|r| r.fills.into()).to_string(),
        least(|r| r.liquidations.into()).to_string(),
        most(|r| r.liquidations.into()).to_string(),
        most(|r| r.short_liquidations.into()).to_string(),
        most(|r| r.house_takes.into()).to_string(),
        most(|r| r.left_below_maintenance.into()).to_string(),
        usdc(most(|r| r.insurance_drawdown.into())),
        usdc(least(|r| r.insurance_end.into())),
        usdc(least(|r| r.house_low.into())),
        usdc(most(|r| r.bad_debt.into())),
        usdc(most(|r| r.unliquidated_debt.into())),
        usdc(most(|r| r.recorded_shortfall.into())),
        format!("{funding:.2}"),
        all().map(|r| r.invariant_failures).sum::<u64>().to_string(),
        worst_seed(reports).to_string(),
    ]);
    let floor = scenario.floor();
    let below_floor: Vec<String> = reports
        .iter()
        .filter(|(_, r)| r.fills < floor.fills || r.liquidations < floor.liquidations)
        .map(|(seed, _)| seed.to_string())
        .collect();
    if !below_floor.is_empty() {
        println!(
            "  below the floor of {} fills and {} liquidations: seeds {}",
            floor.fills,
            floor.liquidations,
            below_floor.join(", ")
        );
    }
    let mut failed = false;
    for (seed, report) in reports {
        if report.invariant_failures > 0 {
            failed = true;
            println!(
                "  seed {seed}: {} invariant failures, first {}",
                report.invariant_failures,
                report.first_failure.as_deref().unwrap_or("unrecorded")
            );
        }
    }
    failed
}

fn usdc(atoms: i128) -> String {
    let sign = if atoms < 0 { "-" } else { "" };
    let atoms = atoms.unsigned_abs();
    let usdc = u128::from(USDC);
    format!("{sign}{}.{:02}", atoms / usdc, atoms % usdc / 10_000)
}
