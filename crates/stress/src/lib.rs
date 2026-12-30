//! Seeded stress runs of the order book engine under the launch settings. A run drives the
//! engine's own calls (orders, the house maker's shared orders, price prints, funding
//! steps, liquidations under the loss rules and shortfall covers) through one named
//! market scenario, checks every invariant after every call, and reports what the
//! insurance fund, the house budget and the shortfall record went through.

mod exchange;
pub mod launch;
mod rng;
mod sim;

/// A named market the simulation can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// Every market wanders for four weeks at its ordinary daily volatility, an hour a
    /// step; the baseline.
    Calm,
    /// The market the traders hold most long falls at the full price bound, every second,
    /// for one to three minutes.
    TrendCrash,
    /// The feed of the market the traders hold most long jumps 25 to 50% down, the jump is
    /// confirmed the next second, and the feed climbs back at the bound while the market
    /// settles.
    Gap,
    /// Every market falls together for one to two minutes, each at half to the whole bound.
    CorrelatedCrash,
    /// The traders crowd long for an hour, then every market falls at the bound for eight
    /// to sixteen seconds, 18 to 33%, while they rush to sell.
    OneSidedCrowd,
    /// The traders crowd long and hold for three days while prices drift down about 0.3%
    /// an hour and funding charges the crowd every hour.
    FundingSqueeze,
    /// Every market climbs about 70% over ninety minutes while the traders buy from the
    /// house.
    HouseBudgetDrain,
}

impl Scenario {
    pub const ALL: [Scenario; 7] = [
        Scenario::Calm,
        Scenario::TrendCrash,
        Scenario::Gap,
        Scenario::CorrelatedCrash,
        Scenario::OneSidedCrowd,
        Scenario::FundingSqueeze,
        Scenario::HouseBudgetDrain,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scenario::Calm => "calm",
            Scenario::TrendCrash => "trend-crash",
            Scenario::Gap => "gap",
            Scenario::CorrelatedCrash => "correlated-crash",
            Scenario::OneSidedCrowd => "one-sided-crowd",
            Scenario::FundingSqueeze => "funding-squeeze",
            Scenario::HouseBudgetDrain => "house-budget-drain",
        }
    }

    pub fn named(name: &str) -> Option<Scenario> {
        Scenario::ALL
            .into_iter()
            .find(|scenario| scenario.name() == name)
    }

    /// The least activity a run of the scenario must show before its money figures say
    /// anything, set under the least that 200 seeds showed.
    pub fn floor(self) -> Floor {
        let (fills, liquidations) = match self {
            Scenario::Calm => (3_000, 1),
            Scenario::TrendCrash => (1_000, 10),
            Scenario::Gap => (800, 1),
            Scenario::CorrelatedCrash => (800, 150),
            Scenario::OneSidedCrowd => (600, 3),
            Scenario::FundingSqueeze => (120, 1),
            Scenario::HouseBudgetDrain => (400, 150),
        };
        Floor {
            fills,
            liquidations,
        }
    }
}

/// The least activity a run must show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Floor {
    pub fills: u64,
    pub liquidations: u64,
}

/// What one run of a scenario did. Money is in quote atoms (USDC has six decimals).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub fills: u64,
    /// Liquidation calls that moved a position: a keeper's takeover or the house's take.
    pub liquidations: u64,
    /// Liquidations whose target ended below zero, so its loss fell on the insurance
    /// seat, the fee seat or the record.
    pub short_liquidations: u64,
    pub house_takes: u64,
    /// The largest fall of the insurance seat's collateral from its high so far.
    pub insurance_drawdown: i64,
    pub insurance_end: i64,
    /// The house seat's lowest cross equity, read every tick.
    pub house_low: i64,
    /// Shortfall the insurance seat did not pay: paid by the fee seat or recorded.
    pub bad_debt: u64,
    /// Shortfall still recorded at the end, which holds every withdrawal and keeps its
    /// market reduce-only.
    pub recorded_shortfall: u64,
    /// Seats still holding a position below maintenance at the end, the house and the
    /// keeper included: liquidations that could not be made.
    pub left_below_maintenance: u64,
    /// What the seats left below zero owe beyond their collateral: a shortfall no
    /// liquidation has realized yet.
    pub unliquidated_debt: u64,
    /// The largest funding rate a step charged, in micro-basis-points per eight hours.
    pub peak_funding_micro_bp: i64,
    pub invariant_failures: u64,
    pub first_failure: Option<String>,
}

/// Runs `scenario` from `seed`.
pub fn run(scenario: Scenario, seed: u64) -> Report {
    let mut sim = sim::Sim::new(seed);
    sim.play(scenario);
    sim.report()
}
