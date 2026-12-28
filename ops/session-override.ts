/**
 * The session bot's override file, `SESSIONS_OVERRIDE_FILE`: what the admin
 * changes of the calendar without a new image.
 *
 *   {
 *     "closures": { "usEquity": [{ "from": "2027-03-09T11:00", "to": "2027-03-09T14:00" }] },
 *     "held": [5]
 *   }
 *
 * `closures` adds unscheduled closures to a schedule, in its local time as the
 * calendar's own closures are written; `held` names the markets the admin
 * closed by hand, which the bot keeps closed, closing one it finds open, until
 * the id is taken out of the file. The bot reads the file at its start and
 * again whenever the file changes; an edit it cannot read is said as an ALERT
 * and the last good one stands.
 */
import { readFileSync, statSync } from "fs";
import type { Calendar, ScheduleName } from "./session-calendar";

export type SessionOverride = {
  closures: Partial<Record<ScheduleName, { from: string; to: string }[]>>;
  held: Set<number>;
};

const SCHEDULES: readonly ScheduleName[] = ["usEquity", "metals"];
const STAMP = /^\d{4}-\d{2}-\d{2}T([01]\d|2[0-3]):[0-5]\d$/;
const MARKET_IDS = 56;

const refused = (why: string) => new Error(`The session override ${why}.`);

/** The override `raw` says, refused whole unless every part reads. */
export function overrideOf(raw: unknown): SessionOverride {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw refused("is not an object");
  }
  const { closures = {}, held = [] } = raw as Record<string, unknown>;
  if (!Array.isArray(held)) throw refused("lists held markets as an array");
  for (const id of held) {
    if (!Number.isInteger(id) || id < 0 || id >= MARKET_IDS) {
      throw refused(`holds ${JSON.stringify(id)}, which is not a market id`);
    }
  }
  if (typeof closures !== "object" || closures === null) {
    throw refused("gives closures as an object by schedule");
  }
  const read: SessionOverride["closures"] = {};
  for (const [name, spans] of Object.entries(closures)) {
    if (!SCHEDULES.includes(name as ScheduleName)) {
      throw refused(
        `names ${name}, which is not a schedule (${SCHEDULES.join(", ")})`,
      );
    }
    if (!Array.isArray(spans)) {
      throw refused(`gives ${name}'s closures as an array`);
    }
    for (const span of spans) {
      const { from, to } = (span ?? {}) as Record<string, unknown>;
      if (
        typeof from !== "string" ||
        typeof to !== "string" ||
        !STAMP.test(from) ||
        !STAMP.test(to) ||
        from >= to
      ) {
        throw refused(
          `has a closure of ${name} that is not a local from and to, such as 2027-03-09T11:00, with from first`,
        );
      }
    }
    read[name as ScheduleName] = spans as { from: string; to: string }[];
  }
  return { closures: read, held: new Set(held as number[]) };
}

/** `calendar` with the override's closures added to each schedule's own. */
export function withOverride(
  calendar: Calendar,
  override: SessionOverride | null,
): Calendar {
  if (override === null) return calendar;
  const merged = { ...calendar };
  for (const name of SCHEDULES) {
    const added = override.closures[name] ?? [];
    merged[name] = {
      ...calendar[name],
      closures: [...calendar[name].closures, ...added],
    };
  }
  return merged;
}

/**
 * Reads the override at `path` now and again whenever its modification time
 * changes, saying what it read; a file that cannot be read is said as an ALERT
 * and the last good override stands. Null without a path. A file that cannot be
 * read at the first read stops the bot, since nothing good stands yet.
 */
export function overrideReader(
  path: string | undefined,
  say: (line: string) => void,
): () => SessionOverride | null {
  if (path === undefined || path === "") return () => null;
  let readAtMs = -1;
  let last: SessionOverride | null = null;
  return () => {
    const changedAt = statSync(path).mtimeMs;
    if (changedAt === readAtMs) return last;
    readAtMs = changedAt;
    try {
      last = overrideOf(JSON.parse(readFileSync(path, "utf8")));
      const closures = Object.values(last.closures).flat().length;
      say(
        `session override read: ${closures} unscheduled closures, held closed: ${[...last.held].join(", ") || "none"}`,
      );
    } catch (error) {
      if (last === null) throw error;
      say(
        `ALERT the session override ${path} cannot be read (${(error as Error).message}); the last one read stands until it is fixed`,
      );
    }
    return last;
  };
}
