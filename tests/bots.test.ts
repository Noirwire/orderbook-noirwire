import {
  mkdtempSync,
  readFileSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "fs";
import { tmpdir } from "os";
import { join } from "path";
import { expect } from "chai";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  ASSET_CLASS,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  Instructions,
  InstructionsV4,
  LIQUIDATION_STATUS,
  ORACLE_HEALTH,
  SESSION,
  UPGRADEABLE_LOADER_ID,
  type MeterState,
  type RiskRow,
} from "../sdk/dist/index.js";
import { Health, healthFile, usedPercent } from "../ops/bot-health";
import type { Target } from "../ops/deployment";
import { botStarts } from "../ops/program";
import {
  groupExposure,
  groupShortfalls,
  markAges,
  sessionStatesOf,
} from "../ops/bot-reads";
import {
  fundingSendable,
  fundingSettled,
  startFundingUpdate,
} from "../ops/crank-funding";
import { afterHeld, countedByHours } from "../ops/crank-hours";
import {
  ROLLUP_READ,
  ROUND,
  SOCKET,
  SOURCE_MAX_BACKOFF_MS,
  crankFaults,
  sourceBackoff,
  sourceDeadlineSeconds,
  sourceDue,
  withoutWoundDown,
  type SourceBackoff,
} from "../ops/crank-sources";
import {
  accountsLanes,
  afterAccountsCall,
  keeperShard,
  shardSeats,
  spreadLanes,
  type AccountsLane,
} from "../ops/keeper-accounts";
import { keeperCalls } from "../ops/keeper-layout";
import { keeperDepositCheck } from "../ops/launch";
import {
  RANGE_CLEAN_PASSES_BEFORE_GROWING,
  afterPassRanges,
  initialRangeWindow,
  meterCallsPerPass,
  meterRefusal,
  nextMeterStep,
  passBudgetSeconds,
  passOrder,
  rangesFrom,
  scanCount,
  staleAfterPass,
  staleCounted,
  startSeat,
} from "../ops/keeper-pass";
import {
  CALENDAR,
  checkedCalendar,
  coverageAlert,
  localTime,
  openedWithin,
  scheduleOf,
  sessionAt,
  type Calendar,
} from "../ops/session-calendar";
import {
  afterDisagreement,
  announceLateCloses,
  announceWoundDown,
  authorityRefusal,
  disagreements,
  lateCloseLine,
  marketHours,
  sessionPlan,
  refusedCall,
  SESSION_TRANSITION_INVALID,
  type MarketSessionState,
} from "../ops/session-plan";
import {
  overrideOf,
  overrideReader,
  withOverride,
} from "../ops/session-override";
import {
  RollupFees,
  afterOutcome,
  failingSince,
  floatAlert,
  givenUp,
  rollupFees,
  roundWasGood,
  type SyncOutcome,
} from "../ops/upkeep";

const NEW_YORK = "America/New_York";
const HOUR_MS = 3_600_000;

/** The instant a New York wall clock reads `time` on `date`, under either of its offsets. */
function newYork(date: string, time: string): number {
  for (const offset of [4, 5]) {
    const ms = Date.parse(`${date}T${time}:00Z`) + offset * HOUR_MS;
    const local = localTime(ms, NEW_YORK);
    if (local.date === date && local.time === time) return ms;
  }
  throw new Error(`${date} ${time} is not a New York time`);
}

const equity = (date: string, time: string) =>
  sessionAt(CALENDAR.usEquity, newYork(date, time));
const metals = (date: string, time: string) =>
  sessionAt(CALENDAR.metals, newYork(date, time));

/** Every date from `from` to `to`, both kept, as `YYYY-MM-DD`. */
function datesBetween(from: string, to: string): string[] {
  const dates: string[] = [];
  for (
    let ms = Date.parse(`${from}T12:00:00Z`);
    ms <= Date.parse(`${to}T12:00:00Z`);
    ms += 24 * HOUR_MS
  ) {
    dates.push(new Date(ms).toISOString().slice(0, 10));
  }
  return dates;
}

/** The New York exchange's full closures from 2026-12-26 to the end of 2027, kept here apart from the data file so a slip in either shows. */
const EQUITY_HOLIDAYS_2027 = [
  "2027-01-01",
  "2027-01-18",
  "2027-02-15",
  "2027-03-26",
  "2027-05-31",
  "2027-06-18",
  "2027-07-05",
  "2027-09-06",
  "2027-11-25",
  "2027-12-24",
];

const stock = (
  session: number,
  sessionChangedAt = 0,
  marketId = 4,
): MarketSessionState => ({
  marketId,
  assetClass: ASSET_CLASS.stock,
  session,
  sessionChangedAt,
});

describe("the trading calendar", () => {
  it("is read from the repo's data, and refuses a schedule it cannot read", () => {
    expect(() => checkedCalendar(CALENDAR)).not.to.throw();
    const broken = JSON.parse(JSON.stringify(CALENDAR)) as Calendar;
    broken.usEquity.weekly[1] = [["16:00", "09:30"]];
    broken.metals.closures.push({ from: "2027-01-01", to: "2027-01-02" });
    expect(() => checkedCalendar(broken)).to.throw(
      /usEquity: weekly day 1.*metals: closure 2027-01-01 to 2027-01-02/,
    );
    expect(() => checkedCalendar({ usEquity: CALENDAR.usEquity })).to.throw(
      /metals: missing/,
    );
  });

  it("covers the next twelve months from 2026-12-25 for both schedules, and says so before its dates run out", () => {
    const from = Date.parse("2026-12-25T12:00:00Z");
    for (const name of ["usEquity", "metals"] as const) {
      expect(CALENDAR[name].coveredFrom <= "2026-12-25").to.equal(true);
      expect(CALENDAR[name].coveredUntil >= "2027-12-25").to.equal(true);
      expect(coverageAlert(name, CALENDAR[name], from)).to.equal(null);
    }
    const near = Date.parse("2028-12-01T12:00:00Z");
    expect(coverageAlert("usEquity", CALENDAR.usEquity, near)).to.match(
      /ALERT calendar usEquity: its dates end on 2028-12-31, in 30 days/,
    );
    const after = Date.parse("2029-01-03T12:00:00Z");
    expect(coverageAlert("metals", CALENDAR.metals, after)).to.match(
      /its dates ended on 2028-12-31, so no market of it is opened or closed/,
    );
    expect(sessionAt(CALENDAR.usEquity, after)).to.equal("unknown");
  });

  it("opens US equities 09:30 to 16:00 New York time on every trading day of the next twelve months, and on no holiday or weekend", () => {
    const holidays = new Set(EQUITY_HOLIDAYS_2027);
    const closedDays: string[] = [];
    for (const date of datesBetween("2026-12-26", "2027-12-31")) {
      const weekday = localTime(newYork(date, "10:00"), NEW_YORK).weekday;
      const trading = weekday >= 1 && weekday <= 5 && !holidays.has(date);
      expect(equity(date, "10:00"), `${date} 10:00`).to.equal(
        trading ? "open" : "closed",
      );
      expect(equity(date, "09:29"), `${date} 09:29`).to.equal("closed");
      expect(equity(date, "16:00"), `${date} 16:00`).to.equal("closed");
      if (weekday >= 1 && weekday <= 5 && !trading) closedDays.push(date);
    }
    expect(closedDays).to.deep.equal(EQUITY_HOLIDAYS_2027);
  });

  it("closes US equities at 13:00 on an early close, and follows New York's clock through both changes of daylight saving", () => {
    expect(equity("2027-11-26", "12:59")).to.equal("open");
    expect(equity("2027-11-26", "13:00")).to.equal("closed");
    expect(equity("2027-11-29", "15:59")).to.equal("open");
    const at = (iso: string) => sessionAt(CALENDAR.usEquity, Date.parse(iso));
    expect(at("2027-01-15T14:29:00Z")).to.equal("closed");
    expect(at("2027-01-15T14:30:00Z")).to.equal("open");
    expect(at("2027-03-15T13:30:00Z")).to.equal("open");
    expect(at("2027-11-08T14:29:00Z")).to.equal("closed");
  });

  it("runs metals Sunday 18:00 to Friday 17:00 New York time with the daily break, and closes them on their holidays", () => {
    expect(metals("2027-02-09", "16:59")).to.equal("open");
    expect(metals("2027-02-09", "17:00")).to.equal("closed");
    expect(metals("2027-02-09", "17:59")).to.equal("closed");
    expect(metals("2027-02-09", "18:00")).to.equal("open");
    expect(metals("2027-02-12", "17:00")).to.equal("closed");
    expect(metals("2027-02-13", "12:00")).to.equal("closed");
    expect(metals("2027-02-14", "17:59")).to.equal("closed");
    expect(metals("2027-02-14", "18:00")).to.equal("open");
    expect(metals("2027-03-25", "20:00"), "Good Friday's eve").to.equal(
      "closed",
    );
    expect(metals("2027-03-26", "10:00"), "Good Friday").to.equal("closed");
    expect(metals("2027-01-18", "13:29")).to.equal("open");
    expect(metals("2027-01-18", "14:00"), "a holiday's halt").to.equal(
      "closed",
    );
    expect(metals("2027-01-18", "18:00")).to.equal("open");
    expect(metals("2026-12-25", "10:00"), "Christmas").to.equal("closed");
  });

  it("says a schedule opened within a span only while it is open and was closed in it", () => {
    const opening = newYork("2027-02-10", "09:31");
    expect(openedWithin(CALENDAR.usEquity, opening, 1_800)).to.equal(true);
    expect(
      openedWithin(CALENDAR.usEquity, newYork("2027-02-10", "10:31"), 1_800),
    ).to.equal(false);
    expect(
      openedWithin(CALENDAR.usEquity, newYork("2027-02-10", "09:00"), 1_800),
    ).to.equal(false);
  });

  it("names a schedule for stocks and metals only: crypto and the index never close", () => {
    expect(scheduleOf(ASSET_CLASS.stock)).to.equal("usEquity");
    expect(scheduleOf(ASSET_CLASS.metal)).to.equal("metals");
    expect(scheduleOf(ASSET_CLASS.crypto)).to.equal(null);
    expect(scheduleOf(ASSET_CLASS.index)).to.equal(null);
  });
});

describe("the session bot's rounds", () => {
  const open = newYork("2027-02-10", "11:00");
  const evening = newYork("2027-02-10", "16:00");
  const of = (
    marketId: number,
    assetClass: number,
    session: number,
  ): MarketSessionState => ({
    marketId,
    assetClass,
    session,
    sessionChangedAt: 0,
  });
  const markets = (session: number): MarketSessionState[] => [
    of(0, ASSET_CLASS.crypto, SESSION.open),
    of(8, ASSET_CLASS.index, SESSION.open),
    stock(session),
    of(9, ASSET_CLASS.metal, session),
  ];

  it("closes a stock at the close and opens it at the open, and never names a crypto or index market", () => {
    const closing = sessionPlan(markets(SESSION.open), CALENDAR, evening, true);
    expect(closing.steps).to.deep.equal([{ marketId: 4, to: SESSION.closed }]);
    expect([...closing.wanted.keys()]).to.deep.equal([4, 9]);
    const opening = sessionPlan(
      markets(SESSION.closed),
      CALENDAR,
      newYork("2027-02-11", "09:30"),
      true,
    );
    expect(opening.steps).to.deep.equal([
      { marketId: 4, to: SESSION.open },
      { marketId: 9, to: SESSION.open },
    ]);
    const weekend = sessionPlan(
      markets(SESSION.open),
      CALENDAR,
      newYork("2027-02-13", "12:00"),
      true,
    );
    expect(weekend.steps.map(({ marketId }) => marketId)).to.deep.equal([4, 9]);
  });

  it("treats a close as due thirty seconds before its scheduled time, and opens no earlier than the calendar says", () => {
    const closeAt = newYork("2027-02-10", "16:00");
    const openAt = newYork("2027-02-11", "09:30");
    const steps = (session: number, at: number) =>
      sessionPlan([stock(session)], CALENDAR, at, true).steps;
    const closing = [{ marketId: 4, to: SESSION.closed }];
    expect(steps(SESSION.open, closeAt - 31_000)).to.deep.equal([]);
    expect(steps(SESSION.open, closeAt - 30_000)).to.deep.equal(closing);
    expect(steps(SESSION.closed, closeAt - 30_000)).to.deep.equal([]);
    expect(steps(SESSION.closed, openAt - 1_000)).to.deep.equal([]);
    expect(steps(SESSION.closed, openAt)).to.deep.equal([
      { marketId: 4, to: SESSION.open },
    ]);
  });

  it("reads a close refused SessionTransitionInvalid as closed already, and an open the same way", () => {
    expect(
      refusedCall(
        { marketId: 4, to: SESSION.closed },
        SESSION_TRANSITION_INVALID,
        "custom program error",
      ),
    ).to.deep.equal({ landed: true, line: "market 4: already closed" });
    expect(
      refusedCall(
        { marketId: 4, to: SESSION.open },
        SESSION_TRANSITION_INVALID,
        "custom program error",
      ),
    ).to.deep.equal({ landed: true, line: "market 4: already opened" });
    expect(
      refusedCall(
        { marketId: 4, to: SESSION.closed },
        null,
        "the rollup did not answer",
      ),
    ).to.deep.equal({
      landed: false,
      line: "market 4: set_session_v4 failed: the rollup did not answer",
    });
  });

  it("says once that a market closed with no frozen mark, and why", () => {
    const closed = {
      session: SESSION.closed,
      mark: 100n,
      publishTime: 1_000n,
      sessionChangedAt: 1_200n,
      maxPriceAge: 60,
      oracleHealth: ORACLE_HEALTH.healthy,
      woundDown: 0,
    };
    expect(lateCloseLine(4, closed)).to.equal(
      "ALERT market 4: closed with no frozen mark (its mark was 200 s old at the close). Its holders' withdrawals are refused until its feed publishes again, at the open at the latest",
    );
    expect(
      lateCloseLine(4, {
        ...closed,
        publishTime: 1_190n,
        oracleHealth: ORACLE_HEALTH.dislocated,
      }),
    ).to.match(/its health was dislocated at the close/);
    expect(
      lateCloseLine(4, { ...closed, publishTime: 1_190n, mark: 0n }),
    ).to.match(/it had no mark at the close/);
    for (const fine of [
      { ...closed, publishTime: 1_140n },
      { ...closed, publishTime: 1_300n },
      { ...closed, session: SESSION.open },
      { ...closed, woundDown: 1 },
    ]) {
      expect(lateCloseLine(4, fine)).to.equal(null);
    }

    const rows = new Map([[4, closed]]);
    const first = announceLateCloses(new Map(), rows);
    expect(first.lines).to.deep.equal([lateCloseLine(4, closed)]);
    expect(announceLateCloses(first.said, rows).lines).to.deep.equal([]);
    const again = announceLateCloses(
      first.said,
      new Map([[4, { ...closed, sessionChangedAt: 90_000n }]]),
    );
    expect(again.lines).to.have.length(1);
  });

  it("sends nothing in steady state, so any number of restarts sends only what is due", () => {
    const steady = [
      stock(SESSION.open),
      of(9, ASSET_CLASS.metal, SESSION.open),
    ];
    expect(sessionPlan(steady, CALENDAR, open, true).steps).to.deep.equal([]);
    expect(sessionPlan(steady, CALENDAR, open, false).steps).to.deep.equal([]);
  });

  it("plans nothing for a wound-down market and says so once, however many rounds go by", () => {
    const wound: MarketSessionState = {
      ...stock(SESSION.open),
      woundDown: true,
    };
    const plan = sessionPlan([wound], CALENDAR, evening, true);
    expect(plan.steps).to.deep.equal([]);
    expect([...plan.wanted.keys()]).to.deep.equal([]);
    expect(disagreements([wound], plan.wanted).size).to.equal(0);
    const first = announceWoundDown(new Set(), [wound]);
    expect(first.lines).to.have.length(1);
    expect(first.lines[0]).to.match(/market 4 is wound down/);
    const again = announceWoundDown(first.said, [wound]);
    expect(again.lines).to.deep.equal([]);
    const metal = of(9, ASSET_CLASS.metal, SESSION.closed);
    const alone = sessionPlan([metal], CALENDAR, evening, true);
    expect(alone.steps, "the metal market has something due").to.have.length(1);
    expect(
      sessionPlan([wound, metal], CALENDAR, evening, true).steps,
      "the other markets are still planned",
    ).to.deep.equal(alone.steps);
  });

  it("reads a market as wound down from the set it is given", () => {
    const rows = new Map([
      [
        4,
        {
          assetClass: ASSET_CLASS.stock,
          session: 0,
          sessionChangedAt: 0n,
        } as RiskRow,
      ],
    ]);
    expect(sessionStatesOf(rows, new Set([4]))[0].woundDown).to.equal(true);
    expect(sessionStatesOf(rows)[0].woundDown).to.equal(undefined);
  });

  it("waits to close while the sessions bit is clear, but opens whatever the bit says, and leaves a market the calendar has no answer for", () => {
    const held = sessionPlan([stock(SESSION.open)], CALENDAR, evening, false);
    expect(held.steps).to.deep.equal([]);
    expect(held.lines[0]).to.match(/sessions bit is clear/);
    const opened = sessionPlan([stock(SESSION.closed)], CALENDAR, open, false);
    expect(opened.steps).to.deep.equal([{ marketId: 4, to: SESSION.open }]);
    const beyond = sessionPlan(
      [stock(SESSION.closed)],
      CALENDAR,
      Date.parse("2029-02-01T16:00:00Z"),
      true,
    );
    expect(beyond.steps).to.deep.equal([]);
    expect(beyond.lines[0]).to.match(/has no answer for now/);
  });

  it("alerts only once a market has differed from its calendar for longer than the bound, again every three minutes, and says when it ends", () => {
    const states = [stock(SESSION.open)];
    const { wanted } = sessionPlan(states, CALENDAR, evening, true);
    const now = disagreements(states, wanted);
    let step = afterDisagreement(new Map(), now, 0, 120_000);
    expect(step.lines).to.deep.equal([]);
    step = afterDisagreement(step.after, now, 119_000, 120_000);
    expect(step.lines).to.deep.equal([]);
    step = afterDisagreement(step.after, now, 120_000, 120_000);
    expect(step.lines[0]).to.match(
      /ALERT market 4: its session on chain is open but the calendar says closed, for 120 s/,
    );
    step = afterDisagreement(step.after, now, 200_000, 120_000);
    expect(step.lines).to.deep.equal([]);
    step = afterDisagreement(step.after, now, 300_000, 120_000);
    expect(step.lines).to.have.length(1);
    const kept = afterDisagreement(step.after, new Map(), 310_000, 120_000);
    expect(kept.after.get(4)?.since).to.equal(0);
    const ended = afterDisagreement(
      step.after,
      new Map([[4, null]]),
      320_000,
      120_000,
    );
    expect(ended.lines[0]).to.match(/RECOVERED market 4/);
    expect(ended.after.size).to.equal(0);
    expect(
      afterDisagreement(new Map(), new Map([[4, null]]), 0, 1).lines,
    ).to.deep.equal([]);
  });

  it("sends nothing unless the root record names its key as the session authority", () => {
    const key = Keypair.generate().publicKey;
    expect(authorityRefusal(key, key)).to.equal(null);
    expect(authorityRefusal(null, key)).to.match(/no session authority/);
    expect(authorityRefusal(PublicKey.unique(), key)).to.match(
      /SessionSignerInvalid/,
    );
  });
});

describe("a market's hours to the crank and the keeper", () => {
  const nowMs = newYork("2027-02-10", "11:00");
  const clock = Math.floor(nowMs / 1_000);

  it("reads crypto and the index as always open, and a stock as closed while its session or its calendar says so", () => {
    const night = newYork("2027-02-10", "22:00");
    for (const assetClass of [ASSET_CLASS.crypto, ASSET_CLASS.index]) {
      expect(
        marketHours(
          { marketId: 0, assetClass, session: 0, sessionChangedAt: 0 },
          CALENDAR,
          clock,
          night,
          1_800,
        ),
      ).to.equal("open");
    }
    const hours = (state: MarketSessionState, at: number) =>
      marketHours(state, CALENDAR, clock, at, 1_800);
    expect(hours(stock(SESSION.closed), nowMs)).to.equal("closed");
    expect(hours(stock(SESSION.open), night)).to.equal("closed");
    expect(hours(stock(SESSION.open), nowMs)).to.equal("open");
  });

  it("reads a market as reopening for the grace after its session or its calendar turned open", () => {
    const hours = (state: MarketSessionState) =>
      marketHours(state, CALENDAR, clock, nowMs, 1_800);
    expect(hours(stock(SESSION.open, clock - 60))).to.equal("reopening");
    expect(hours(stock(SESSION.open, clock - 1_800))).to.equal("open");
    const justOpened = newYork("2027-02-10", "09:40");
    expect(
      marketHours(
        stock(SESSION.open),
        CALENDAR,
        Math.floor(justOpened / 1_000),
        justOpened,
        1_800,
      ),
    ).to.equal("reopening");
  });
});

describe("the crank on a closed market", () => {
  it("counts a closed market's silence and incidents as nothing, an incident in the grace after its open as nothing, and every fault as a fault", () => {
    expect(countedByHours("silent", "open")).to.deep.equal({
      counted: "silent",
      silent: true,
      held: null,
    });
    expect(countedByHours("silent", "closed")).to.deep.equal({
      counted: "unchanged",
      silent: false,
      held: { kind: "quiet", outcome: "silent" },
    });
    expect(countedByHours("dislocated", "closed").held?.kind).to.equal(
      "closed incident",
    );
    expect(countedByHours("settling", "reopening")).to.deep.equal({
      counted: "unchanged",
      silent: false,
      held: { kind: "reopening gap", outcome: "settling" },
    });
    expect(countedByHours("silent", "reopening").counted).to.equal("silent");
    expect(countedByHours("dislocated", "open").counted).to.equal("dislocated");
    expect(countedByHours("refused", "closed").counted).to.equal("refused");
    expect(countedByHours("unreadable", "reopening").counted).to.equal(
      "unreadable",
    );
  });

  it("never gives up over a market that stays closed and silent, or settles a gap at its open, however long", () => {
    let streaks = new Map<string, number>();
    for (let round = 0; round < 10_000; round += 1) {
      streaks = afterOutcome(
        streaks,
        "market 4",
        countedByHours(
          round % 2 ? "silent" : "settling",
          round < 5_000 ? "closed" : "reopening",
        ).counted,
      );
    }
    expect(streaks.get("market 4")).to.equal(0);
    expect(
      givenUp(streaks, new Map([["market 4", 0]]), 10_000_000, 6_000),
    ).to.equal(null);
  });

  it("says a quiet feed once, an incident when it begins and every three minutes, and each when it ends", () => {
    const quiet = countedByHours("silent", "closed").held;
    const gap = countedByHours("dislocated", "reopening").held;
    const held = (detail: typeof gap) => new Map([["market 4", detail]]);
    let step = afterHeld(new Map(), held(quiet), 0, 1_800);
    expect(step.lines).to.have.length(1);
    expect(step.lines[0]).to.match(/expected while closed, so not counted/);
    step = afterHeld(step.after, held(quiet), 600_000, 1_800);
    expect(step.lines).to.deep.equal([]);
    step = afterHeld(step.after, held(gap), 610_000, 1_800);
    expect(step.lines[0]).to.match(/ALERT market 4: dislocated at its open/);
    step = afterHeld(step.after, held(gap), 700_000, 1_800);
    expect(step.lines).to.deep.equal([]);
    step = afterHeld(step.after, held(gap), 790_000, 1_800);
    expect(step.lines[0]).to.match(/, still: the reopening gap/);
    const kept = afterHeld(step.after, new Map(), 800_000, 1_800);
    expect(kept.after.has("market 4")).to.equal(true);
    step = afterHeld(step.after, held(null), 820_000, 1_800);
    expect(step.lines[0]).to.match(/reopening gap ended after about 210 s/);
    expect(step.after.size).to.equal(0);
  });
});

describe("the crank with one market in trouble", () => {
  const MARKETS = Array.from({ length: 11 }, (_, id) => `market ${id}`);
  const SOURCES = [...MARKETS, "USDC guard"];

  it("keeps every other source synced every round for 900 s while one market settles and another is refused, and stops only on its own faults", () => {
    let streaks = new Map<string, number>();
    let since = new Map<string, number>();
    const backoffs = new Map<string, SourceBackoff | null>();
    let tries = 0;
    let pings = 0;
    for (let now = 0; now <= 900_000; now += 200) {
      for (const source of SOURCES) {
        if (!sourceDue(backoffs.get(source), now)) continue;
        let outcome: SyncOutcome = "synced";
        if (source === "market 3") {
          outcome = countedByHours("settling", "open").counted;
        }
        if (source === "market 5") {
          tries += 1;
          outcome = "refused";
        }
        streaks = afterOutcome(streaks, source, outcome);
        backoffs.set(
          source,
          sourceBackoff(backoffs.get(source) ?? null, outcome, 200, now),
        );
      }
      for (const fault of [ROLLUP_READ, SOCKET, ROUND]) {
        streaks = afterOutcome(streaks, fault, "synced");
      }
      since = failingSince(since, streaks, now);
      expect(
        givenUp(crankFaults(streaks), since, now, 6_000),
        `at ${now} ms`,
      ).to.equal(null);
      for (const healthy of SOURCES.filter(
        (name) => name !== "market 3" && name !== "market 5",
      )) {
        expect(streaks.get(healthy), `${healthy} at ${now} ms`).to.equal(0);
      }
      if (roundWasGood(streaks, false)) pings += 1;
    }
    expect(pings, "the dead-man's switch is held throughout").to.equal(0);
    expect(streaks.get("market 3")).to.be.greaterThan(4_000);
    expect(
      tries,
      "the refused market is tried on its own backoff, at least every 10 s",
    ).to.be.within(90, 100);
    expect(
      givenUp(streaks, since, 900_000, 6_000),
      "without the filter the same streaks would have stopped it",
    ).to.not.equal(null);

    for (let now = 900_200; now <= 907_000; now += 200) {
      streaks = afterOutcome(streaks, ROLLUP_READ, "unreadable");
      since = failingSince(since, streaks, now);
    }
    expect(givenUp(crankFaults(streaks), since, 907_000, 6_000)).to.equal(
      ROLLUP_READ,
    );
  });

  it("backs a refused or unreadable source off on its own, doubling to 10 s, and clears it on anything else", () => {
    let backoff: SourceBackoff | null = null;
    const waits: number[] = [];
    for (let round = 0; round < 8; round += 1) {
      backoff = sourceBackoff(backoff, "unreadable", 200, 1_000);
      waits.push(backoff!.retryAtMs - 1_000);
    }
    expect(waits).to.deep.equal([
      200,
      400,
      800,
      1_600,
      3_200,
      6_400,
      SOURCE_MAX_BACKOFF_MS,
      SOURCE_MAX_BACKOFF_MS,
    ]);
    expect(sourceDue(backoff, 1_000 + SOURCE_MAX_BACKOFF_MS - 1)).to.equal(
      false,
    );
    expect(sourceDue(backoff, 1_000 + SOURCE_MAX_BACKOFF_MS)).to.equal(true);
    for (const outcome of [
      "synced",
      "unchanged",
      "raced",
      "silent",
      "future",
      "dislocated",
      "settling",
      "depegged",
    ] as SyncOutcome[]) {
      expect(sourceBackoff(backoff, outcome, 200, 2_000), outcome).to.equal(
        null,
      );
    }
    expect(sourceDue(null, 0)).to.equal(true);
    expect(sourceDue(undefined, 0)).to.equal(true);
    expect(sourceDeadlineSeconds(15), "two thirds of the round").to.equal(10);
    expect(sourceDeadlineSeconds(1)).to.equal(1);
  });

  it("drops a wound-down market's source and clears its failure streak, so a feed that stays dead raises nothing", () => {
    const found = [
      { name: "market 3", marketId: 3 },
      { name: "market 4", marketId: 4 },
      { name: "USDC guard", marketId: null },
    ];
    const streaks = new Map([
      ["market 3", 0],
      ["market 4", 7],
    ]);
    const kept = withoutWoundDown(found, new Set([4]), streaks);
    expect(kept.live.map(({ name }) => name)).to.deep.equal([
      "market 3",
      "USDC guard",
    ]);
    expect(kept.cleared).to.deep.equal(["market 4"]);
    expect(kept.streaks.get("market 4")).to.equal(0);
    expect(roundWasGood(kept.streaks, false)).to.equal(true);
  });

  it("alerts an incident on an open market or the USDC guard when it begins, every three minutes and when it ends, and counts it for the ping only", () => {
    expect(countedByHours("settling", "open")).to.deep.equal({
      counted: "settling",
      silent: false,
      held: { kind: "open incident", outcome: "settling" },
    });
    const depeg = countedByHours("depegged", "open").held;
    let step = afterHeld(new Map(), new Map([["USDC guard", depeg]]), 0, 1_800);
    expect(step.lines[0]).to.match(
      /^ALERT USDC guard: depegged\. The crank goes on syncing it and every other source/,
    );
    const gap = countedByHours("dislocated", "open").held;
    step = afterHeld(new Map(), new Map([["market 3", gap]]), 0, 1_800);
    expect(step.lines[0]).to.match(
      /^ALERT market 3: dislocated\. The crank goes on syncing it and every other source; .*ACTION=market-status MARKET=<its id> STATUS=active/,
    );
    step = afterHeld(step.after, new Map([["market 3", gap]]), 180_000, 1_800);
    expect(step.lines[0]).to.match(/^ALERT market 3: dislocated, still\./);
    step = afterHeld(step.after, new Map([["market 3", null]]), 200_000, 1_800);
    expect(step.lines).to.deep.equal([
      "market 3: open incident ended after about 200 s",
    ]);
  });

  it("puts each source's outcome, its failing rounds and its retry in the health file", () => {
    const health = new Health("crank", "devnet");
    health.source("market 5", {
      outcome: "refused",
      failingRounds: 3,
      retryAtMs: 1_800,
    });
    health.source("market 3", {
      outcome: "settling",
      failingRounds: 40,
      retryAtMs: null,
    });
    expect(health.report(1_000).sources).to.deep.equal({
      "market 3": { outcome: "settling", failingRounds: 40, retryAtMs: null },
      "market 5": { outcome: "refused", failingRounds: 3, retryAtMs: 1_800 },
    });
    expect(new Health("keeper", "devnet").report(0)).to.not.have.property(
      "sources",
    );
  });

  it("gives up only on its own faults, sends every source's sync at once under its own deadline, and does not back the whole round off for one source", () => {
    const crank = readFileSync("ops/crank.ts", "utf8").replace(/\s+/g, " ");
    expect(crank).to.include("givenUp( crankFaults(streaks),");
    expect(crank).to.include("await Promise.all( found.map(");
    expect(crank).to.include("sourceDeadlineSeconds(deadlineSeconds)");
    expect(crank).to.not.include("errored ||= result.errored");
  });
});

describe("the session bot's override file", () => {
  const stock = (marketId: number, session: number) => ({
    marketId,
    assetClass: ASSET_CLASS.stock,
    session,
    sessionChangedAt: 0,
  });
  const tuesdayNoonNewYork = Date.parse("2027-03-09T17:00:00Z");

  it("closes a schedule for an unscheduled closure and holds a market the admin closed by hand, without a new image", () => {
    const override = overrideOf({
      closures: {
        usEquity: [{ from: "2027-03-09T11:00", to: "2027-03-09T14:00" }],
      },
      held: [5],
    });
    const calendar = withOverride(CALENDAR, override);
    expect(sessionAt(CALENDAR.usEquity, tuesdayNoonNewYork)).to.equal("open");
    expect(sessionAt(calendar.usEquity, tuesdayNoonNewYork)).to.equal("closed");
    expect(
      CALENDAR.usEquity.closures,
      "the image's calendar",
    ).to.not.deep.include({ from: "2027-03-09T11:00", to: "2027-03-09T14:00" });
    const plan = sessionPlan(
      [stock(4, SESSION.closed), stock(5, SESSION.closed)],
      CALENDAR,
      tuesdayNoonNewYork,
      true,
      override.held,
    );
    expect(plan.steps, "market 5 stays closed while held").to.deep.equal([
      { marketId: 4, to: SESSION.open },
    ]);
    expect(plan.lines.join("\n")).to.match(
      /market 5: held closed by the override file/,
    );
    const open = sessionPlan(
      [stock(5, SESSION.open)],
      CALENDAR,
      tuesdayNoonNewYork,
      true,
      override.held,
    );
    expect(open.steps).to.deep.equal([{ marketId: 5, to: SESSION.closed }]);
  });

  it("refuses an override it cannot read whole", () => {
    expect(overrideOf({})).to.deep.equal({ closures: {}, held: new Set() });
    for (const bad of [
      { held: [56] },
      { held: ["5"] },
      { closures: { crypto: [] } },
      { closures: { usEquity: [{ from: "2027-03-09", to: "x" }] } },
      {
        closures: {
          usEquity: [{ from: "2027-03-09T14:00", to: "2027-03-09T11:00" }],
        },
      },
      [],
    ]) {
      expect(() => overrideOf(bad), JSON.stringify(bad)).to.throw(
        /^The session override /,
      );
    }
  });

  it("reads the file at the start and again whenever it changes, keeping the last good one over a broken edit", () => {
    const path = join(
      mkdtempSync(join(tmpdir(), "sessions-")),
      "override.json",
    );
    const lines: string[] = [];
    expect(overrideReader(undefined, (line) => lines.push(line))()).to.equal(
      null,
    );
    writeFileSync(path, JSON.stringify({ held: [4] }));
    const read = overrideReader(path, (line) => lines.push(line));
    expect([...(read()?.held ?? [])]).to.deep.equal([4]);
    expect(read(), "unchanged, not read again").to.equal(read());
    writeFileSync(path, JSON.stringify({ held: [4, 6] }));
    utimesSync(path, new Date(), new Date(Date.now() + 5_000));
    expect([...(read()?.held ?? [])]).to.deep.equal([4, 6]);
    writeFileSync(path, "{ broken");
    utimesSync(path, new Date(), new Date(Date.now() + 10_000));
    expect([...(read()?.held ?? [])], "the last good one").to.deep.equal([
      4, 6,
    ]);
    expect(lines.join("\n")).to.match(
      /ALERT the session override .* cannot be read/,
    );
    expect(
      lines.filter((line) => line.startsWith("session override read")),
    ).to.have.length(2);
  });
});

describe("the crank's funding updates while paused", () => {
  const targets = [
    { marketId: 0, withExt: true },
    { marketId: 4, withExt: true },
    { marketId: 9, withExt: false },
  ];

  it("sends no update the program would refuse for a pause, and every one whose clock runs", () => {
    expect(fundingSendable(targets, false, false, new Set())).to.deep.equal(
      targets,
    );
    expect(
      fundingSendable(targets, false, true, new Set()),
      "every clock off while the exchange is paused",
    ).to.deep.equal([]);
    expect(
      fundingSendable(targets, true, true, new Set()),
      "a clock runs where there is an extension",
    ).to.deep.equal(targets.slice(0, 2));
    expect(
      fundingSendable(targets, true, false, new Set([4, 9])),
      "a paused market without a running clock",
    ).to.deep.equal(targets.slice(0, 2));
    expect(fundingSendable(targets, false, false, new Set([4]))).to.deep.equal([
      targets[0],
      targets[2],
    ]);
  });

  it("counts each market's failed updates in a row in the health file, back to zero on a success", async () => {
    const health = new Health("crank", "devnet");
    const failures = new Map<number, number>();
    const settle = (failed: boolean) =>
      fundingSettled(health, failures, 4, failed);
    settle(true);
    settle(true);
    expect(health.report(0).markets[4]).to.deep.equal({ fundingFailures: 2 });
    settle(false);
    expect(health.report(0).markets[4]).to.deep.equal({ fundingFailures: 0 });

    const settled: boolean[] = [];
    startFundingUpdate(
      PublicKey.default,
      { marketId: 4, withExt: true },
      1,
      async () => {
        throw new Error("refused");
      },
      () => {},
      (failed) => settled.push(failed),
    );
    await new Promise((done) => setTimeout(done, 20));
    expect(settled).to.deep.equal([true]);
    const crank = readFileSync("ops/crank.ts", "utf8").replace(/\s+/g, " ");
    expect(crank).to.include(
      "(failed) => fundingSettled(rig.health, fundingFailures, target.marketId, failed)",
    );
  });
});

describe("the keeper's pass bounds", () => {
  it("starts the next pass at half the smallest range that ran out of compute, and wins the size back only after clean passes, up to the configured range", () => {
    let window = initialRangeWindow(64);
    window = afterPassRanges(window, [64, 32, 16], 64);
    expect(window).to.deep.equal({ seats: 8, cleanPasses: 0 });
    window = afterPassRanges(window, [8], 64);
    expect(window.seats).to.equal(4);
    const one = afterPassRanges({ seats: 1, cleanPasses: 0 }, [1], 64);
    expect(one.seats).to.equal(1);
    for (let pass = 1; pass < RANGE_CLEAN_PASSES_BEFORE_GROWING; pass += 1) {
      window = afterPassRanges(window, [], 64);
      expect(window.seats).to.equal(4);
    }
    window = afterPassRanges(window, [], 64);
    expect(window).to.deep.equal({ seats: 8, cleanPasses: 0 });
    let full = initialRangeWindow(64);
    for (let pass = 0; pass < 100; pass += 1) {
      full = afterPassRanges(full, [], 64);
    }
    expect(full.seats).to.equal(64);
  });

  it("starts each pass where the last one stopped, round the markets, from the seat it had not swept", () => {
    expect(passOrder([3, 1, 2, 10], null)).to.deep.equal([1, 2, 3, 10]);
    const third = { marketId: 3, seat: 40 };
    expect(passOrder([1, 2, 3, 10], third)).to.deep.equal([3, 10, 1, 2]);
    expect(passOrder([1, 2, 10], third)).to.deep.equal([10, 1, 2]);
    expect(passOrder([1, 2], { marketId: 9, seat: 0 })).to.deep.equal([1, 2]);
    expect(startSeat({ marketId: 3, seat: 40 }, 3)).to.equal(40);
    expect(startSeat({ marketId: 3, seat: 40 }, 10)).to.equal(0);
    expect(startSeat(null, 3)).to.equal(0);
    expect(
      rangesFrom(
        [
          { start: 2, count: 8 },
          { start: 10, count: 8 },
          { start: 18, count: 8 },
        ],
        12,
      ),
    ).to.deep.equal([
      { start: 12, count: 6 },
      { start: 18, count: 8 },
    ]);
  });

  it("gives the liquidation step two thirds of the pass's deadline unless named, never more than the deadline", () => {
    expect(passBudgetSeconds(null, 180)).to.equal(120);
    expect(passBudgetSeconds(30, 180)).to.equal(30);
    expect(passBudgetSeconds(600, 180)).to.equal(180);
    expect(passBudgetSeconds(null, 1)).to.equal(1);
  });

  it("keeps the staleness of a market the pass did not reach, and gives none to a closed market", () => {
    const before = new Map([
      [1, 100],
      [2, 200],
      [3, 300],
    ]);
    const after = staleAfterPass(before, [2, 5], [1, 2, 5], 1_000);
    expect([...after].sort(([a], [b]) => a - b)).to.deep.equal([
      [2, 200],
      [3, 300],
      [5, 1_000],
    ]);
    expect(staleCounted([2, 4, 5], new Set([4]))).to.deep.equal([2, 5]);
  });

  it("scans until the meter's sweep is set, then applies page by page, in a bounded number of calls", () => {
    const meter: MeterState = {
      ready: true,
      booked: 0n,
      cap: 0n,
      highWater: 0n,
      inflowTotal: 0n,
      outflowTotal: 0n,
      sweepSurplus: 0n,
      sweepEpoch: 0,
      stage: 0,
      sweepNext: 0,
    };
    expect(nextMeterStep(meter, 2_048)).to.deep.equal({
      kind: "scan",
      count: 2_048,
    });
    expect(nextMeterStep({ ...meter, sweepNext: 3 }, 2_048)).to.deep.equal({
      kind: "apply",
      page: 2,
    });
    expect(meterCallsPerPass(4_096, 2_048, [0, 1, 9, 17])).to.equal(16 + 3 + 1);
    expect(scanCount(0)).to.equal(1);
    expect(scanCount(9_000)).to.equal(4_096);
  });

  it("reads a refused meter call: compute halves the scan, another caller's move rereads, nothing recorded ends the sweep", () => {
    const custom = (code: number) =>
      `failed: {"InstructionError":[1,{"Custom":${code}}]}`;
    expect(meterRefusal("exceeded CUs meter at BPF instruction")).to.equal(
      "compute",
    );
    expect(meterRefusal(custom(6266))).to.equal("reread");
    expect(meterRefusal(custom(6267))).to.equal("reread");
    expect(meterRefusal(custom(6202))).to.equal("clear");
    expect(meterRefusal(custom(6265))).to.equal("scan range");
    expect(meterRefusal(custom(6000))).to.equal("failed");
  });

  it("gives back empty seats on both layouts, with the next layout's own release there", () => {
    const instructions = new Instructions(PublicKey.unique());
    const caller = PublicKey.unique();
    const hex = (calls: ReturnType<typeof keeperCalls>) =>
      calls.release(caller, 64, 32).data.toString("hex");
    expect(hex(keeperCalls(instructions, EXCHANGE_LAYOUT, [1]))).to.equal(
      instructions.releaseEmptySeats(caller, 64, 32).data.toString("hex"),
    );
    expect(hex(keeperCalls(instructions, EXCHANGE_LAYOUT_NEXT, [1]))).to.equal(
      new InstructionsV4(instructions.programId)
        .releaseEmptySeats(caller, 64, 32)
        .data.toString("hex"),
    );
    const keeper = readFileSync("ops/keeper.ts", "utf8").replace(/\s+/g, " ");
    expect(keeper).to.include("calls.release(owner.publicKey, start, count)");
    expect(keeper).to.not.include("if (!(await callsNow(on)).upkeep) return;");
    for (const file of ["ops/keeper.ts", "ops/keeper-layout.ts"]) {
      const header = readFileSync(file, "utf8")
        .split("*/")[0]
        .replace(/\s+/g, " ");
      expect(header, file).to.not.match(
        /release sweep,? which ha(s|ve) no form|release sweep ha(s|ve) no next-layout form/,
      );
      expect(header, file).to.include("release_empty_seats_v4");
    }
  });

  it("builds the meter's scan and apply on the next layout and none on the current one", () => {
    const instructions = new Instructions(PublicKey.unique());
    expect(keeperCalls(instructions, EXCHANGE_LAYOUT, [1]).meter).to.equal(
      null,
    );
    const calls = keeperCalls(instructions, EXCHANGE_LAYOUT_NEXT, [1, 9, 10]);
    const scan = calls.meter?.scan(2_048);
    const apply = calls.meter?.apply(1);
    expect(scan?.data.subarray(0, 8).toString("hex")).to.equal(
      "77d7915ae9b94776",
    );
    expect(apply?.data.subarray(0, 8).toString("hex")).to.equal(
      "cf186ea64ecc3fa0",
    );
  });

  it("alerts on the exchange's float only under its floor", () => {
    expect(floatAlert(1_000n, 1_000n)).to.equal(null);
    expect(floatAlert(999n, 1_000n)).to.match(/ALERT the exchange's float/);
  });
});

describe("the keeper's account-wide pass", () => {
  const DONE = 0;
  const packed = (seat: number, market: number, named: boolean) =>
    BigInt(seat) | (BigInt(market) << 32n) | (named ? 1n << 40n : 0n);

  /**
   * A table as the program sweeps it: `due` holds, for a seat, the markets a
   * takeover is due on. A call passes at most `reach` seats, takes over what is
   * due on its acting market, names the first seat due elsewhere, and stops at
   * a takeover on a market of `noMargin`.
   */
  function table(due: Map<number, number[]>, reach: number, noMargin = -1) {
    const taken: string[] = [];
    const calls: AccountsLane[] = [];
    const call = (lane: AccountsLane) => {
      calls.push(lane);
      const end = lane.start + lane.count;
      let from = lane.fromMarket;
      let passed = 0;
      for (let seat = lane.start; seat < end; seat += 1, from = 0) {
        if (passed === reach) {
          return { orderSeq: packed(seat, from, false), status: DONE, code: 0 };
        }
        passed += 1;
        for (;;) {
          const market = (due.get(seat) ?? [])
            .filter((id) => id >= from)
            .sort((a, b) => a - b)[0];
          if (market === undefined) break;
          if (market !== lane.acting) {
            return {
              orderSeq: packed(seat, market, true),
              status: DONE,
              code: 0,
            };
          }
          if (market === noMargin) {
            return {
              orderSeq: packed(seat, market, false),
              status: LIQUIDATION_STATUS.liquidatorMarginInsufficient,
              code: 0,
            };
          }
          taken.push(`${seat}:${market}`);
          due.set(
            seat,
            (due.get(seat) ?? []).filter((id) => id !== market),
          );
          from = market + 1;
        }
      }
      return { orderSeq: packed(end, 0, false), status: DONE, code: 0 };
    };
    return { taken, calls, call };
  }

  /** A whole pass over the table, `width` lanes spread again before each round. */
  function passOver(
    on: ReturnType<typeof table>,
    lanes: AccountsLane[],
    usable: number[],
    width = 4,
  ) {
    let pending = lanes;
    for (let round = 0; pending.length > 0; round += 1) {
      expect(round, "the pass ends").to.be.below(1_000);
      pending = spreadLanes(pending, width).flatMap((lane) => {
        const after = afterAccountsCall(lane, on.call(lane), usable);
        return after === null ? [] : [after];
      });
    }
  }

  it("begins with one lane per order key over the trader seats, none for an empty span, and never asks a call for more seats than its count holds", () => {
    expect(accountsLanes(0, 10, 4, 7)).to.deep.equal([
      { start: 2, count: 2, fromMarket: 0, acting: 7 },
      { start: 4, count: 2, fromMarket: 0, acting: 7 },
      { start: 6, count: 2, fromMarket: 0, acting: 7 },
      { start: 8, count: 2, fromMarket: 0, acting: 7 },
    ]);
    expect(accountsLanes(6, 9, 4, 1).map(({ start }) => start)).to.deep.equal([
      6, 7, 8,
    ]);
    expect(accountsLanes(5, 5, 4, 1)).to.deep.equal([]);
    expect(accountsLanes(0, 2, 4, 1)).to.deep.equal([]);
    const wide = accountsLanes(0, 1_000_000, 4, 1);
    expect(wide.every(({ count }) => count <= 0xffff)).to.equal(true);
    expect(wide.reduce((sum, { count }) => sum + count, 0)).to.equal(999_998);
  });

  it("halves the longest lane while an order key stands idle, keeping the seat under way and its market with the lower half", () => {
    const one = { start: 10, count: 9, fromMarket: 3, acting: 5 };
    expect(spreadLanes([one], 2)).to.deep.equal([
      { start: 10, count: 5, fromMarket: 3, acting: 5 },
      { start: 15, count: 4, fromMarket: 0, acting: 5 },
    ]);
    const four = spreadLanes([one], 4);
    expect(four.map(({ start, count }) => [start, count])).to.deep.equal([
      [10, 3],
      [15, 2],
      [13, 2],
      [17, 2],
    ]);
    expect(spreadLanes([{ ...one, count: 1 }], 4)).to.have.length(1);
    expect(spreadLanes([], 4)).to.deep.equal([]);
    expect(spreadLanes([one, one, one, one], 4)).to.have.length(4);
  });

  it("goes on from the call's cursor, acts on the market a seat was named for, and ends when the seats are done", () => {
    const lane = { start: 2, count: 100, fromMarket: 0, acting: 1 };
    const result = (orderSeq: bigint, status = DONE) => ({
      orderSeq,
      status,
      code: 0,
    });
    expect(
      afterAccountsCall(lane, result(packed(40, 0, false)), [1, 4]),
    ).to.deep.equal({ start: 40, count: 62, fromMarket: 0, acting: 1 });
    expect(
      afterAccountsCall(lane, result(packed(40, 4, true)), [1, 4]),
    ).to.deep.equal({ start: 40, count: 62, fromMarket: 4, acting: 4 });
    expect(
      afterAccountsCall(lane, result(packed(102, 0, false)), [1, 4]),
    ).to.equal(null);
  });

  it("tries a seat from the next market up when the named one cannot be acted on, or the keeper's margin or slots refused the takeover", () => {
    const lane = { start: 2, count: 100, fromMarket: 0, acting: 1 };
    expect(
      afterAccountsCall(
        lane,
        { orderSeq: packed(40, 4, true), status: DONE, code: 0 },
        [1, 6],
      ),
    ).to.deep.equal({ start: 40, count: 62, fromMarket: 5, acting: 1 });
    for (const status of [
      LIQUIDATION_STATUS.liquidatorMarginInsufficient,
      LIQUIDATION_STATUS.liquidatorSlotsFull,
    ]) {
      expect(
        afterAccountsCall(
          lane,
          { orderSeq: packed(40, 1, false), status, code: 0 },
          [1, 6],
        ),
      ).to.deep.equal({ start: 40, count: 62, fromMarket: 2, acting: 1 });
    }
  });

  it("moves to another market when the one it acted on went stale, and ends the lane when none is left", () => {
    const lane = { start: 2, count: 100, fromMarket: 3, acting: 3 };
    const stale = {
      orderSeq: packed(2, 3, false),
      status: LIQUIDATION_STATUS.stalePrice,
      code: 0,
    };
    expect(afterAccountsCall(lane, stale, [1, 6])).to.deep.equal({
      start: 2,
      count: 100,
      fromMarket: 3,
      acting: 1,
    });
    expect(afterAccountsCall(lane, stale, [])).to.equal(null);
  });

  it("takes over every seat on every market it is due on, each once, whatever a call reaches and wherever the seats sit", () => {
    for (const reach of [1, 3, 50]) {
      const due = new Map([
        [2, [0, 5]],
        [3, [5]],
        [9, [0, 1, 5]],
        [40, [1]],
        [41, [0]],
      ]);
      const on = table(due, reach);
      passOver(on, accountsLanes(0, 64, 4, 0), [0, 1, 5]);
      expect([...on.taken].sort(), `reach ${reach}`).to.deep.equal(
        ["2:0", "2:5", "3:5", "40:1", "41:0", "9:0", "9:1", "9:5"].sort(),
      );
    }
  });

  it("leaves what is due on a market it may not act on, or cannot carry, and still takes the seat's other markets", () => {
    const stale = table(
      new Map([
        [2, [0, 3, 5]],
        [7, [3]],
      ]),
      50,
    );
    passOver(stale, accountsLanes(0, 16, 4, 0), [0, 5]);
    expect(stale.taken).to.deep.equal(["2:0", "2:5"]);
    const short = table(new Map([[2, [0, 3, 5]]]), 50, 3);
    passOver(short, accountsLanes(0, 16, 1, 0), [0, 3, 5], 1);
    expect(short.taken).to.deep.equal(["2:0", "2:5"]);
  });

  it("sweeps a table that is empty above its seats in use in a call per order key, where a sweep per market sent one per market", () => {
    const on = table(new Map(), 1_000_000);
    passOver(on, accountsLanes(0, 4_096, 4, 0), [0, 1, 2, 3, 4, 5, 6, 7]);
    expect(on.calls).to.have.length(4);
  });

  it("gives each of several keepers its own equal run of the table's trader seats, and every seat to exactly one", () => {
    expect(shardSeats({ index: 0, of: 1 }, 2_048)).to.deep.equal({
      from: 0,
      to: 2_048,
    });
    const parts = [0, 1, 2, 3].map((index) =>
      shardSeats({ index, of: 4 }, 2_050),
    );
    expect(parts).to.deep.equal([
      { from: 0, to: 514 },
      { from: 514, to: 1_026 },
      { from: 1_026, to: 1_538 },
      { from: 1_538, to: 2_050 },
    ]);
    for (const of of [1, 2, 3, 7, 64]) {
      const runs = Array.from({ length: of }, (_, index) =>
        shardSeats({ index, of }, 2_048),
      );
      expect(runs[0].from).to.equal(0);
      expect(runs[of - 1].to).to.equal(2_048);
      runs
        .slice(1)
        .forEach((run, at) => expect(run.from).to.equal(runs[at].to));
    }
  });

  it("reads KEEPER_SHARD as an index of a number of keepers, the whole table when unset, and refuses anything else", () => {
    expect(keeperShard(undefined)).to.deep.equal({ index: 0, of: 1 });
    expect(keeperShard("")).to.deep.equal({ index: 0, of: 1 });
    expect(keeperShard("1/2")).to.deep.equal({ index: 1, of: 2 });
    expect(keeperShard(" 63/64 ")).to.deep.equal({ index: 63, of: 64 });
    for (const wrong of ["2/2", "0/0", "1", "-1/2", "a/b", "0/65", "1/2/3"]) {
      expect(() => keeperShard(wrong), wrong).to.throw(/KEEPER_SHARD/);
    }
  });
});

describe("the bots' start", () => {
  it("each long-running bot refuses, on mainnet, a deployed program that is not the build here, before its first round", async () => {
    const built = Uint8Array.from({ length: 64 }, (_, nth) => nth + 1);
    const folder = mkdtempSync(join(tmpdir(), "bot-start-"));
    const builtAt = join(folder, "orderbook.so");
    writeFileSync(builtAt, built);
    const deployedBytes = Uint8Array.from(built, (byte, nth) =>
      nth === 10 ? byte ^ 1 : byte,
    );
    const programData = new Uint8Array(45 + deployedBytes.length);
    new DataView(programData.buffer).setUint32(0, 3, true);
    programData.set(deployedBytes, 45);
    const programId = Keypair.generate().publicKey;
    const on = {
      profile: "mainnet",
      builtProgramPath: builtAt,
      instructions: new Instructions(programId),
      rollupUrl: "unreachable:",
      solana: {
        getAccountInfo: async () => ({
          owner: UPGRADEABLE_LOADER_ID,
          data: Buffer.from(programData),
        }),
      },
    } as unknown as Target;
    let refused: unknown = null;
    await botStarts(on).catch((error: unknown) => {
      refused = error;
    });
    expect(String(refused)).to.match(/is not the build.*Nothing was sent\./);
    for (const bot of [
      "ops/crank.ts",
      "ops/keeper.ts",
      "ops/sessions.ts",
      "ops/inbox-credit.ts",
    ]) {
      const source = readFileSync(bot, "utf8");
      expect(source, bot).to.include("await botStarts(on);");
      expect(source, bot).to.not.include("await rollupIsRunBy(on);");
    }
  });
});

describe("the bots' health", () => {
  const row = (assetClass: number, uncoveredShortfall: bigint): RiskRow => ({
    mark: 1_000n,
    publishTime: 90n,
    uncoveredShortfall,
    fundingIndex: 0n,
    reopenUntil: 0n,
    sessionChangedAt: 50n,
    maxPriceAge: 10,
    imBps: 0,
    mmBps: 0,
    closeGuardBps: 0,
    kind: 0,
    status: 0,
    oracleHealth: 0,
    session: SESSION.closed,
    incidentOpen: 0,
    assetClass,
    openInterestCap: 0n,
    liqPenaltyBps: 0,
    lossCapped: 0,
    debtWaits: 0,
    woundDown: 0,
    owing: 0,
    insuranceSpent: 0n,
    settledAt: 0n,
  });

  it("gives each group's loss at its planned gap against its room from the rows, and the room only where the fund is known", () => {
    const rows = new Map([
      [
        0,
        {
          ...row(ASSET_CLASS.crypto, 0n),
          mark: 1_000_000n,
          openInterestCap: 1_000n,
          liqPenaltyBps: 100,
        },
      ],
      [
        4,
        {
          ...row(ASSET_CLASS.stock, 0n),
          mark: 2_000_000n,
          openInterestCap: 1_000n,
          liqPenaltyBps: 100,
          insuranceSpent: 100_000_000n,
        },
      ],
    ]);
    const settings = {
      keeperSteps: 3,
      gapBps: [2_000, 1_200, 1_000] as [number, number, number],
      shareBps: [4_000, 4_000, 2_000] as [number, number, number],
    };
    expect(groupExposure(rows, settings, 500_000_000n)).to.deep.equal({
      crypto: { lossAtGap: "190000000", room: "240000000", fits: true },
      "stocks and index": {
        lossAtGap: "220000000",
        room: "140000000",
        fits: false,
      },
      metals: { lossAtGap: "0", room: "120000000", fits: true },
    });
    expect(groupExposure(rows, settings, null).crypto).to.deep.equal({
      lossAtGap: "190000000",
      room: null,
      fits: null,
    });
    const health = new Health("keeper", "devnet");
    health.exposure(groupExposure(rows, settings, null));
    expect(health.report(0).exposure?.crypto.lossAtGap).to.equal("190000000");
  });

  it("checks the keeper's collateral against the margin of taking over the largest position the position caps allow, and puts the check in its health", () => {
    const market = (positionCap: bigint, mark: bigint, imBps: number) => ({
      params: { positionCap, imBps },
      mark,
    });
    const markets = [
      market(52n, 719_210n, 2_000),
      market(154n, 719_210n, 2_000),
      market(300n, 0n, 2_000),
    ];
    expect(keeperDepositCheck(22_151_668n, markets)).to.deep.equal({
      collateral: "22151668",
      needed: "22151668",
      enough: true,
    });
    expect(keeperDepositCheck(22_151_667n, markets).enough).to.equal(false);
    expect(keeperDepositCheck(0n, []).enough).to.equal(true);
    const health = new Health("keeper", "devnet");
    expect(health.report(0)).to.not.have.property("keeperDeposit");
    health.keeperDeposit(keeperDepositCheck(1n, markets));
    expect(health.report(0).keeperDeposit).to.deep.equal({
      collateral: "1",
      needed: "22151668",
      enough: false,
    });
  });

  it("keeps each duty's last success and failure, each market's fields, each group's shortfall and custody against its cap", () => {
    const health = new Health("keeper", "devnet");
    health.duty("pass", true, 10);
    health.duty("pass", false, 20);
    health.market(9, { hours: "closed" });
    health.market(4, { markAgeSeconds: 3 });
    health.market(4, { hours: "open" });
    const rows = new Map([
      [0, row(ASSET_CLASS.crypto, 5n)],
      [4, row(ASSET_CLASS.stock, 7n)],
      [8, row(ASSET_CLASS.index, 1n)],
      [9, row(ASSET_CLASS.metal, 0n)],
    ]);
    health.shortfalls(groupShortfalls(rows));
    health.custodyOf(750n, 1_000n);
    expect(health.report(30)).to.deep.equal({
      v: 1,
      bot: "keeper",
      network: "devnet",
      writtenAtMs: 30,
      duties: { pass: { lastSuccessMs: 10, lastFailureMs: 20 } },
      markets: {
        4: { markAgeSeconds: 3, hours: "open" },
        9: { hours: "closed" },
      },
      groups: { crypto: "5", "stocks and index": "8", metals: "0" },
      custody: { booked: "750", cap: "1000", usedPercent: 75 },
    });
    expect(usedPercent(1n, 0n)).to.equal(100);
    expect(markAges(rows, 100).get(4)).to.equal(10);
    expect(sessionStatesOf(rows)[1]).to.deep.equal({
      marketId: 4,
      assetClass: ASSET_CLASS.stock,
      session: SESSION.closed,
      sessionChangedAt: 50,
    });
  });

  it("puts the keeper's signer balance and its last pass's length in its health file", () => {
    const health = new Health("keeper", "devnet");
    expect(health.report(0)).to.not.have.property("signerLamports");
    health.keeper({ signerLamports: 49_000_000, lastPassSeconds: 4.8 });
    expect(health.report(0)).to.include({
      signerLamports: 49_000_000,
      lastPassSeconds: 4.8,
    });
    const keeper = readFileSync("ops/keeper.ts", "utf8").replace(/\s+/g, " ");
    expect(keeper).to.include("health.keeper({");
    expect(keeper).to.include("rollupFees(on, owner.publicKey, health)");
    expect(keeper).to.include("signerLamports: fees.lamports");
  });

  it("writes the report readable by all, whole, and says a failing write once", () => {
    const dir = mkdtempSync(join(tmpdir(), "bot-health-"));
    const path = join(dir, "health.json");
    const write = healthFile(path, "TEST_HEALTH_FILE");
    write(new Health("crank", "devnet").report(5));
    expect(JSON.parse(readFileSync(path, "utf8")).writtenAtMs).to.equal(5);
    expect(statSync(path).mode & 0o777).to.equal(0o644);
    const said: string[] = [];
    const failing = healthFile(join(dir, "missing", "h.json"), "X", (line) =>
      said.push(line),
    );
    failing(new Health("crank", "devnet").report(6));
    failing(new Health("crank", "devnet").report(7));
    expect(said).to.have.length(1);
    expect(said[0]).to.match(/health to X failed/);
    healthFile(undefined, "X")(new Health("crank", "devnet").report(8));
  });
});

describe("the bots' rollup fees", () => {
  const PAYER = "Payer1111111111111111111111111111111111111";
  const MINUTE_MS = 60_000;

  /** Fees whose reads give `balances` in turn (an error is a read that fails), with their health and the lines they said. */
  function feesOf(balances: (number | Error)[], alertPerHour = 0) {
    const health = new Health("crank", "devnet");
    const said: string[] = [];
    let read = 0;
    const fees = new RollupFees(
      PAYER,
      async () => {
        const next = balances[read];
        read += 1;
        if (next instanceof Error) throw next;
        return next;
      },
      alertPerHour,
      health,
      (line) => said.push(line),
    );
    return { fees, health, said };
  }

  it("records the balance as read, with nothing spent and no alert while it holds or grows", async () => {
    const { fees, health, said } = feesOf([1_000_000, 1_000_000, 2_000_000]);
    expect(health.report(0)).to.not.have.property("rollupFees");
    expect(fees.lamports).to.equal(null);
    expect(await fees.check(0)).to.equal(false);
    expect(await fees.check(1_000)).to.equal(false);
    expect(await fees.check(2_000)).to.equal(false);
    expect(fees.lamports).to.equal(2_000_000);
    expect(fees.alerting).to.equal(false);
    expect(health.report(3_000).rollupFees).to.deep.equal({
      lamports: 2_000_000,
      spentLamports: 0,
      spentLastHourLamports: 0,
      alerting: false,
    });
    expect(said).to.deep.equal([]);
  });

  it("alerts when the balance falls at all between two reads with only calls meant to be free sent, whatever the setting, for an hour, again every three minutes, then says RECOVERED", async () => {
    const { fees, health, said } = feesOf(
      [1_000_000, 999_995, 999_995, 999_995, 999_995],
      1_000_000,
    );
    await fees.check(0);
    expect(await fees.check(MINUTE_MS)).to.equal(true);
    expect(said).to.have.length(1);
    expect(said[0]).to.match(/^ALERT crank: /);
    expect(said[0]).to.include(PAYER);
    expect(said[0]).to.include("5 lamports");
    expect(said[0]).to.include("only calls meant to be free");
    expect(said[0]).to.include("skip preflight");
    expect(health.report(0).rollupFees).to.deep.equal({
      lamports: 999_995,
      spentLamports: 5,
      spentLastHourLamports: 5,
      alerting: true,
    });
    expect(await fees.check(2 * MINUTE_MS)).to.equal(true);
    expect(said).to.have.length(1);
    expect(await fees.check(4 * MINUTE_MS)).to.equal(true);
    expect(said).to.have.length(2);
    expect(said[1]).to.match(/^ALERT crank: /);
    expect(await fees.check(61 * MINUTE_MS)).to.equal(false);
    expect(said).to.have.length(3);
    expect(said[2]).to.match(/^RECOVERED crank: .*after about 3600 s$/);
    expect(health.report(0).rollupFees).to.deep.equal({
      lamports: 999_995,
      spentLamports: 5,
      spentLastHourLamports: 0,
      alerting: false,
    });
  });

  it("counts a fall across a paid send as spent and alerts on it only past ROLLUP_SPEND_ALERT_PER_HOUR, which unset is any spend", async () => {
    const allowed = feesOf([1_000_000, 995_000, 990_000, 989_000], 10_000);
    await allowed.fees.check(0);
    allowed.fees.paidElsewhere();
    expect(await allowed.fees.check(MINUTE_MS)).to.equal(false);
    allowed.fees.paidElsewhere();
    expect(await allowed.fees.check(2 * MINUTE_MS)).to.equal(false);
    expect(allowed.health.report(0).rollupFees?.spentLastHourLamports).to.equal(
      10_000,
    );
    allowed.fees.paidElsewhere();
    expect(await allowed.fees.check(3 * MINUTE_MS)).to.equal(true);
    expect(allowed.said).to.have.length(1);
    expect(allowed.said[0]).to.include("11000 lamports in the last hour");
    expect(allowed.said[0]).to.include("ROLLUP_SPEND_ALERT_PER_HOUR (10000)");
    const unset = feesOf([1_000_000, 999_999]);
    await unset.fees.check(0);
    unset.fees.paidElsewhere();
    expect(await unset.fees.check(MINUTE_MS)).to.equal(true);
    expect(unset.said[0]).to.include("ROLLUP_SPEND_ALERT_PER_HOUR (0)");
    const next = feesOf([1_000_000, 995_000, 990_000], 1_000_000);
    await next.fees.check(0);
    next.fees.paidElsewhere();
    expect(await next.fees.check(MINUTE_MS)).to.equal(false);
    expect(await next.fees.check(2 * MINUTE_MS)).to.equal(true);
    expect(next.said[0]).to.include("only calls meant to be free");
  });

  it("counts a paid send's fee that shows a read or two late as paid, alerts on a real overspend, and on a fall long after the send", async () => {
    const late = feesOf([1_000, 1_000, 995], 1_000_000);
    await late.fees.check(0);
    late.fees.paidElsewhere();
    expect(await late.fees.check(MINUTE_MS)).to.equal(false);
    expect(await late.fees.check(2 * MINUTE_MS)).to.equal(false);
    expect(late.said).to.deep.equal([]);
    expect(late.health.report(0).rollupFees?.spentLamports).to.equal(5);
    const over = feesOf([1_000_000, 1_000_000, 900_000], 10_000);
    await over.fees.check(0);
    over.fees.paidElsewhere();
    await over.fees.check(MINUTE_MS);
    expect(await over.fees.check(2 * MINUTE_MS)).to.equal(true);
    expect(over.said[0]).to.include("ROLLUP_SPEND_ALERT_PER_HOUR (10000)");
    const stale = feesOf([1_000, 1_000, 1_000, 1_000, 1_000, 995], 1_000_000);
    await stale.fees.check(0);
    stale.fees.paidElsewhere();
    for (let read = 1; read <= 4; read += 1) {
      await stale.fees.check(read * MINUTE_MS);
    }
    expect(await stale.fees.check(5 * MINUTE_MS)).to.equal(true);
    expect(stale.said[0]).to.include("only calls meant to be free");
  });

  it("says a read that fails once until one works, changes nothing on it, and makes one read at a time", async () => {
    const { fees, health, said } = feesOf([
      1_000,
      new Error("socket hang up"),
      new Error("socket hang up"),
      900,
    ]);
    await fees.check(0);
    expect(await fees.check(1)).to.equal(false);
    expect(await fees.check(2)).to.equal(false);
    expect(said).to.have.length(1);
    expect(said[0]).to.match(/rollup balance read failed: socket hang up/);
    expect(fees.lamports).to.equal(1_000);
    expect(await fees.check(3)).to.equal(true);
    expect(said[1]).to.match(/rollup balance read works again/);
    expect(said[2]).to.include("100 lamports");
    expect(health.report(0).rollupFees?.lamports).to.equal(900);
    let reads = 0;
    let answer = (_: number) => {};
    const slow = new RollupFees(
      PAYER,
      () => {
        reads += 1;
        return new Promise<number>((resolve) => {
          answer = resolve;
        });
      },
      0,
      new Health("keeper", "devnet"),
      () => {},
    );
    const first = slow.check(0);
    const second = slow.check(1);
    expect(reads).to.equal(1);
    answer(5);
    await Promise.all([first, second]);
    expect(slow.lamports).to.equal(5);
  });

  it("reads each bot's own fee payer on the rollup, as the keeper read its signer, takes the setting from ROLLUP_SPEND_ALERT_PER_HOUR, and has each bot hold back its ping while the alert stands", async () => {
    const payer = Keypair.generate().publicKey;
    const asked: string[] = [];
    const on = {
      rollup: {
        getBalance: async (key: PublicKey) => {
          asked.push(key.toBase58());
          return asked.length === 1 ? 1_000 : 990;
        },
      },
    } as unknown as Target;
    const before = process.env.ROLLUP_SPEND_ALERT_PER_HOUR;
    try {
      process.env.ROLLUP_SPEND_ALERT_PER_HOUR = "lots";
      expect(() =>
        rollupFees(on, payer, new Health("sessions", "devnet")),
      ).to.throw(/ROLLUP_SPEND_ALERT_PER_HOUR is lots/);
      process.env.ROLLUP_SPEND_ALERT_PER_HOUR = "10";
      const health = new Health("sessions", "devnet");
      const fees = rollupFees(on, payer, health);
      await fees.check(0);
      fees.paidElsewhere();
      expect(await fees.check(1)).to.equal(false);
      expect(asked).to.deep.equal([payer.toBase58(), payer.toBase58()]);
      expect(health.report(0).rollupFees?.spentLamports).to.equal(10);
    } finally {
      if (before === undefined) delete process.env.ROLLUP_SPEND_ALERT_PER_HOUR;
      else process.env.ROLLUP_SPEND_ALERT_PER_HOUR = before;
    }
    const sources = Object.fromEntries(
      [
        ["ops/crank.ts", "crankKey.publicKey, rig.health"],
        ["ops/keeper.ts", "owner.publicKey, health"],
        ["ops/sessions.ts", "key.publicKey, health"],
        ["ops/inbox-credit.ts", "key.publicKey, health"],
      ].map(([bot, payerAndHealth]) => {
        const source = readFileSync(bot, "utf8").replace(/\s+/g, " ");
        expect(source, bot).to.include(`rollupFees(on, ${payerAndHealth})`);
        expect(source, bot).to.include("fees.check(");
        return [bot, source];
      }),
    );
    expect(sources["ops/keeper.ts"]).to.not.include("getBalance(owner");
    expect(sources["ops/crank.ts"]).to.include(
      "!fees.alerting && mayPing(roundWasGood(streaks, errored), fires.failing) &&",
    );
    expect(sources["ops/crank.ts"]).to.include("void fees.check(now);");
    expect(sources["ops/keeper.ts"]).to.include(
      "if (await fees.check(Date.now())) alert = true; const healthy = sweepHealthy(",
    );
    expect(sources["ops/sessions.ts"]).to.include(
      "if (await fees.check(Date.now())) good = false; write(health.report(Date.now())); if (good) void alive();",
    );
    expect(sources["ops/inbox-credit.ts"]).to.include(
      "if (await fees.check(Date.now())) outcome = { ...outcome, healthy: false };",
    );
    expect(sources["ops/inbox-credit.ts"]).to.match(
      /io\.refund = async \(record, mint\) => \{ fees\.paidElsewhere\(\); await refundOnSolana\(record, mint\); \};/,
    );
  });
});

describe("the bots' make targets and image commands", () => {
  const makefile = readFileSync("Makefile", "utf8");
  const blocks = makefile.split("\n\n");
  const ruleOf = (network: string) =>
    blocks.find((block) => block.includes(`: ${network}-%: sdk-build`)) ?? "";
  const phony = blocks.find((block) => block.startsWith(".PHONY:")) ?? "";
  const entrypoint = readFileSync("docker/entrypoint.sh", "utf8");

  it("runs every bot through the rehearsal and mainnet rules, and from the image, the inbox crediting bot among them", () => {
    for (const bot of ["crank", "keeper", "sessions", "inbox-credit"]) {
      expect(makefile, bot).to.include(`TOOL_${bot} := $(RUN) ops/${bot}.ts`);
      for (const network of ["rehearsal", "mainnet"]) {
        expect(ruleOf(network), `${network}-${bot}`).to.match(
          new RegExp(`(^|\\s)${network}-${bot}(\\s|:)`),
        );
        expect(phony, `${network}-${bot}`).to.match(
          new RegExp(`\\s${network}-${bot}\\s`),
        );
      }
      expect(entrypoint, bot).to.match(new RegExp(`'${bot}'`));
    }
    expect(entrypoint).to.include('  inbox-credit) role="$tool" ;;');
  });
});
