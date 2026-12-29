/**
 * The trading calendar the session bot opens and closes markets by, and the
 * crank and the keeper read to tell a closed market's quiet feed from a fault.
 * The program has no calendar (docs/next-layout/05-markets-risk-funding-and-sessions.md,
 * 7.1): the dates live in `ops/session-calendar-data.json`, one schedule a kind of
 * session, in the exchange's local time of each schedule. A schedule is a set
 * of open spans a weekday, less whole days closed (`holidays`), the rest of a
 * day after an early close (`earlyCloses`) and any span closed by hand
 * (`closures`, local `YYYY-MM-DDTHH:MM`, the end left out). Outside the dates
 * a schedule covers its answer is unknown, and nothing acts on an unknown.
 */
import { ASSET_CLASS } from "../sdk/dist/index.js";
import data from "./session-calendar-data.json";

/** An open span of a local day, `HH:MM` to `HH:MM`, the end left out; `24:00` is the end of the day. */
export type Span = [string, string];

export type Schedule = {
  timeZone: string;
  /** The first and last local date the schedule answers for. */
  coveredFrom: string;
  coveredUntil: string;
  /** The open spans of each weekday, Sunday first. */
  weekly: Span[][];
  holidays: string[];
  earlyCloses: Record<string, string>;
  closures: { from: string; to: string }[];
};

export type ScheduleName = "usEquity" | "metals";
export type Calendar = Record<ScheduleName, Schedule>;

/** What a schedule says of a moment. */
export type CalendarSession = "open" | "closed" | "unknown";

const TIME = /^([01]\d|2[0-3]):[0-5]\d$|^24:00$/;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
const STAMP = /^\d{4}-\d{2}-\d{2}T([01]\d|2[0-3]):[0-5]\d$/;

/** What is wrong with `schedule` as data, one line each; none for a schedule the functions here can read. */
export function scheduleProblems(schedule: Schedule): string[] {
  const problems: string[] = [];
  if (!DATE.test(schedule.coveredFrom) || !DATE.test(schedule.coveredUntil)) {
    problems.push("coveredFrom and coveredUntil must be YYYY-MM-DD");
  }
  if (schedule.weekly.length !== 7) {
    problems.push("weekly must hold seven days, Sunday first");
  }
  schedule.weekly.forEach((spans, day) =>
    spans.forEach((span) => {
      if (
        span.length !== 2 ||
        !TIME.test(span[0]) ||
        !TIME.test(span[1]) ||
        span[0] >= span[1]
      ) {
        problems.push(`weekly day ${day}: ${JSON.stringify(span)} is no span`);
      }
    }),
  );
  for (const day of schedule.holidays) {
    if (!DATE.test(day)) problems.push(`holiday ${day} is no date`);
  }
  for (const [day, time] of Object.entries(schedule.earlyCloses)) {
    if (!DATE.test(day) || !TIME.test(time)) {
      problems.push(`early close ${day} ${time} is no date and time`);
    }
  }
  for (const { from, to } of schedule.closures) {
    if (!STAMP.test(from) || !STAMP.test(to) || from >= to) {
      problems.push(`closure ${from} to ${to} is no span`);
    }
  }
  return problems;
}

/** `raw` as a calendar, refused with every problem of each schedule when it cannot be read. */
export function checkedCalendar(raw: unknown): Calendar {
  const calendar = raw as Calendar;
  const problems = (["usEquity", "metals"] as const).flatMap((name) =>
    calendar?.[name]
      ? scheduleProblems(calendar[name]).map((line) => `${name}: ${line}`)
      : [`${name}: missing`],
  );
  if (problems.length > 0) {
    throw new Error(
      `ops/session-calendar-data.json cannot be read: ${problems.join("; ")}`,
    );
  }
  return calendar;
}

/** The calendar kept in the repo. */
export const CALENDAR: Calendar = checkedCalendar(data);

/** Days before the end of a schedule's dates at which the bots say it must be extended. */
export const CALENDAR_WARN_DAYS = 60;

const DAY_MS = 86_400_000;
const MINUTE_MS = 60_000;

/** The schedule a market of `assetClass` follows, or null for a class that never closes (crypto and the index). */
export function scheduleOf(assetClass: number): ScheduleName | null {
  if (assetClass === ASSET_CLASS.stock) return "usEquity";
  if (assetClass === ASSET_CLASS.metal) return "metals";
  return null;
}

/** The schedules the markets of `assetClasses` follow, each once. */
export const schedulesOf = (assetClasses: number[]): ScheduleName[] => [
  ...new Set(
    assetClasses.flatMap((assetClass) => {
      const name = scheduleOf(assetClass);
      return name === null ? [] : [name];
    }),
  ),
];

const formats = new Map<string, Intl.DateTimeFormat>();

const formatIn = (timeZone: string) => {
  const held = formats.get(timeZone);
  if (held) return held;
  const made = new Intl.DateTimeFormat("en-US", {
    timeZone,
    hourCycle: "h23",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    weekday: "short",
  });
  formats.set(timeZone, made);
  return made;
};

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/** The local date, weekday (Sunday 0) and `HH:MM` of `ms` in `timeZone`. */
export function localTime(
  ms: number,
  timeZone: string,
): { date: string; weekday: number; time: string } {
  const parts = Object.fromEntries(
    formatIn(timeZone)
      .formatToParts(new Date(ms))
      .map(({ type, value }) => [type, value]),
  );
  return {
    date: `${parts.year}-${parts.month}-${parts.day}`,
    weekday: WEEKDAYS.indexOf(parts.weekday),
    time: `${parts.hour}:${parts.minute}`,
  };
}

/** What `schedule` says of the moment `ms`. */
export function sessionAt(schedule: Schedule, ms: number): CalendarSession {
  const { date, weekday, time } = localTime(ms, schedule.timeZone);
  if (date < schedule.coveredFrom || date > schedule.coveredUntil) {
    return "unknown";
  }
  if (schedule.holidays.includes(date)) return "closed";
  const early = schedule.earlyCloses[date];
  if (early !== undefined && time >= early) return "closed";
  const stamp = `${date}T${time}`;
  if (schedule.closures.some(({ from, to }) => stamp >= from && stamp < to)) {
    return "closed";
  }
  const spans = schedule.weekly[weekday] ?? [];
  return spans.some(([from, to]) => time >= from && time < to)
    ? "open"
    : "closed";
}

/**
 * Whether `schedule` turned open within the last `seconds` before `ms`: open
 * now, and closed at some minute of that span. Every boundary of a schedule
 * falls on a minute, so a step of a minute sees each.
 */
export function openedWithin(
  schedule: Schedule,
  ms: number,
  seconds: number,
): boolean {
  if (sessionAt(schedule, ms) !== "open") return false;
  for (let back = MINUTE_MS; back <= seconds * 1_000; back += MINUTE_MS) {
    if (sessionAt(schedule, ms - back) === "closed") return true;
  }
  return false;
}

const DAY_SECONDS = 86_400;

/** Seconds from the start of a local day to `HH:MM`. */
const secondsInto = (time: string) => {
  const [hours, minutes] = time.split(":").map(Number);
  return (hours * 60 + minutes) * 60;
};

/**
 * The shortest session of the weekly spans, in seconds, a span that ends `24:00`
 * joined to the next day's span from `00:00`. Holidays and early closes are left
 * out, so it is the shortest full session.
 */
export function shortestFullSession(schedule: Schedule): number {
  const sessions: { from: number; to: number }[] = [];
  schedule.weekly.forEach((spans, day) => {
    for (const [from, to] of spans) {
      const start = day * DAY_SECONDS + secondsInto(from);
      const end = day * DAY_SECONDS + secondsInto(to);
      const last = sessions.at(-1);
      if (last?.to === start) last.to = end;
      else sessions.push({ from: start, to: end });
    }
  });
  const week = 7 * DAY_SECONDS;
  const first = sessions[0];
  const last = sessions.at(-1);
  if (sessions.length > 1 && first?.from === 0 && last?.to === week) {
    first.from = last.from - week;
    sessions.pop();
  }
  return Math.min(...sessions.map(({ from, to }) => to - from));
}

/** The days left before `ms` passes the last date of `schedule`, rounded down. */
export function daysCovered(schedule: Schedule, ms: number): number {
  const end = Date.parse(`${schedule.coveredUntil}T23:59:59Z`);
  return Math.floor((end - ms) / DAY_MS);
}

/** The line that says a schedule's dates run out, or null while more than `CALENDAR_WARN_DAYS` days are left. */
export function coverageAlert(
  name: ScheduleName,
  schedule: Schedule,
  ms: number,
): string | null {
  const left = daysCovered(schedule, ms);
  if (left > CALENDAR_WARN_DAYS) return null;
  return left < 0
    ? `ALERT calendar ${name}: its dates ended on ${schedule.coveredUntil}, so no market of it is opened or closed. Add the coming year to ops/session-calendar-data.json`
    : `ALERT calendar ${name}: its dates end on ${schedule.coveredUntil}, in ${left} days. Add the coming year to ops/session-calendar-data.json`;
}
