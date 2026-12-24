/**
 * What `ops/next-admin.ts` decides apart from the network, so it can be checked
 * without one: which admin step of the next layout a run asks for, with which
 * figures, and whether it sends. Every figure is refused unless it is plainly a
 * number in range; nothing is guessed.
 */
import {
  ATTACHED_EXITS,
  CORE4,
  INBOX_CREDIT,
  ISOLATED_MARGIN,
  LAUNCH_MARKETS,
  NEW_CLAIMS,
  NEW_FUNDING,
  SESSIONS,
  SHARED_BUDGET,
  SIZING,
  VAULT,
  sizingInBounds,
  type SizingSettings,
} from "../sdk/dist/index.js";
import {
  applyRequested,
  statusRequest,
  type StatusName,
} from "./administering";

type Settings = Record<string, string | undefined>;

export const NEXT_ADMIN_ACTIONS = [
  "features",
  "update-market",
  "market-status",
  "create-market",
  "heap",
  "market-ext",
  "custody-cap",
  "inbox-skip",
  "sizing",
] as const;
export type NextAdminAction = (typeof NEXT_ADMIN_ACTIONS)[number];

const U64_MAX = (1n << 64n) - 1n;
const I64_MAX = (1n << 63n) - 1n;
const BPS_MAX = 10_000n;
const MARKET_IDS = 56;

export type NextAdminRequest = { apply: boolean } & (
  | { action: "features"; gates: number }
  | {
      action: "update-market";
      marketId: number;
      openInterestCap: bigint | null;
      positionCap: bigint | null;
      maxPriceAge: bigint | null;
      imBps: number | null;
      mmBps: number | null;
    }
  | { action: "market-status"; marketId: number; status: StatusName }
  | { action: "create-market"; marketId: number; openInterestCap: bigint }
  | { action: "heap" | "market-ext"; marketId: number }
  | { action: "custody-cap"; cap: bigint; stage: number | null }
  | { action: "inbox-skip"; depositor: string }
  | { action: "sizing"; settings: SizingSettings }
);

/** Three whole numbers, comma separated, each at most `most`: one a sizing group. */
function perGroup(
  name: string,
  value: string | undefined,
  most: bigint,
): [number, number, number] {
  const parts = (value ?? "").split(",");
  if (parts.length !== 3) {
    throw new Error(
      `Set ${name} to three numbers, comma separated: crypto, stocks and index, metals. Nothing was sent.`,
    );
  }
  const [crypto, stocks, metals] = parts.map((part) =>
    Number(wholeNumber(name, part.trim(), most)),
  );
  return [crypto, stocks, metals];
}

/** The sizing settings `KEEPER_STEPS`, `GAPS` and `SHARES` ask for, refused unless within the program's bounds. */
function sizingOf(settings: Settings): SizingSettings {
  const sizing: SizingSettings = {
    keeperSteps: Number(
      wholeNumber("KEEPER_STEPS", settings.KEEPER_STEPS, 255n),
    ),
    gapBps: perGroup("GAPS", settings.GAPS, BPS_MAX),
    shareBps: perGroup("SHARES", settings.SHARES, BPS_MAX),
  };
  if (!sizingInBounds(sizing)) {
    throw new Error(
      "The sizing settings are outside the program's bounds: KEEPER_STEPS 1 to 6, each gap 500 to 10,000 bp, shares summing to 10,000 bp at most. Nothing was sent.",
    );
  }
  return sizing;
}

function wholeNumber(
  name: string,
  value: string | undefined,
  most: bigint,
): bigint {
  if (value === undefined || value === "") {
    throw new Error(`Set ${name}. Nothing was sent.`);
  }
  if (!/^(0|[1-9]\d*)$/.test(value) || BigInt(value) > most) {
    throw new Error(
      `${name} is ${value}, which is not a whole number from 0 to ${most}. Nothing was sent.`,
    );
  }
  return BigInt(value);
}

function marketOf(settings: Settings): number {
  return Number(wholeNumber("MARKET", settings.MARKET, BigInt(MARKET_IDS - 1)));
}

/** `MARKET`, refused unless it is one of the launch markets, whose settings the command takes. */
function launchMarketOf(settings: Settings): number {
  const marketId = marketOf(settings);
  if (!LAUNCH_MARKETS.some((market) => market.id === marketId)) {
    throw new Error(
      `MARKET is ${marketId}, which is not a launch market (${LAUNCH_MARKETS.map((market) => market.id).join(", ")}). Nothing was sent.`,
    );
  }
  return marketId;
}

/** The feature bits of the root record's gates, by the names the contract gives them. */
export const FEATURE_BITS: Record<string, number> = {
  core4: CORE4,
  new_claims: NEW_CLAIMS,
  attached_exits: ATTACHED_EXITS,
  new_funding: NEW_FUNDING,
  isolated_margin: ISOLATED_MARGIN,
  vault: VAULT,
  shared_budget: SHARED_BUDGET,
  inbox_credit: INBOX_CREDIT,
  sessions: SESSIONS,
  sizing: SIZING,
};

/** Every bit `FEATURE_BITS` names; a request for any other is refused here, before the program refuses it. */
const DEFINED_BITS = Object.values(FEATURE_BITS).reduce(
  (all, bit) => all | bit,
  0,
);

/** The gates `GATES` asks for: a whole number whose every bit is a feature the program defines. */
function gatesOf(settings: Settings): number {
  const gates = Number(wholeNumber("GATES", settings.GATES, 0xffffffffn));
  if ((gates & ~DEFINED_BITS) !== 0) {
    throw new Error(
      `GATES is ${gates}, which sets a bit no feature uses. Nothing was sent.`,
    );
  }
  return gates;
}

/** The names of the bits set in `gates`, in bit order. */
export function gateNames(gates: number): string[] {
  return Object.entries(FEATURE_BITS)
    .filter(([, bit]) => (gates & bit) !== 0)
    .sort(([, a], [, b]) => a - b)
    .map(([name]) => name);
}

/** The run `ACTION` and the figures it needs ask for, refused unless each is plainly given. */
export function nextAdminRequest(settings: Settings): NextAdminRequest {
  const action = NEXT_ADMIN_ACTIONS.find((name) => name === settings.ACTION);
  if (!action) {
    throw new Error(
      `Set ACTION to one of ${NEXT_ADMIN_ACTIONS.join(", ")}${settings.ACTION ? `, not ${settings.ACTION}` : ""}. Nothing was sent.`,
    );
  }
  const apply = applyRequested(settings);
  switch (action) {
    case "features":
      return { action, apply, gates: gatesOf(settings) };
    case "update-market": {
      const optional = (name: string, most: bigint) =>
        settings[name] === undefined || settings[name] === ""
          ? null
          : wholeNumber(name, settings[name], most);
      const change = {
        openInterestCap: optional("OPEN_INTEREST_CAP", U64_MAX),
        positionCap: optional("POSITION_CAP", U64_MAX),
        maxPriceAge: optional("MAX_PRICE_AGE", I64_MAX),
        imBps: optional("IM_BPS", BPS_MAX),
        mmBps: optional("MM_BPS", BPS_MAX),
      };
      if (Object.values(change).every((value) => value === null)) {
        throw new Error(
          "Set OPEN_INTEREST_CAP, POSITION_CAP, MAX_PRICE_AGE, IM_BPS or MM_BPS. Nothing was sent.",
        );
      }
      return {
        action,
        apply,
        marketId: marketOf(settings),
        ...change,
        imBps: change.imBps === null ? null : Number(change.imBps),
        mmBps: change.mmBps === null ? null : Number(change.mmBps),
      };
    }
    case "market-status":
      return {
        action,
        apply,
        marketId: marketOf(settings),
        status: statusRequest(settings).status,
      };
    case "heap":
      return { action, apply, marketId: marketOf(settings) };
    case "market-ext":
      return { action, apply, marketId: launchMarketOf(settings) };
    case "create-market": {
      const marketId = launchMarketOf(settings);
      const openInterestCap = wholeNumber(
        "OPEN_INTEREST_CAP",
        settings.OPEN_INTEREST_CAP,
        U64_MAX,
      );
      if (openInterestCap === 0n) {
        throw new Error(
          "OPEN_INTEREST_CAP is 0: a market needs a cap above zero. Nothing was sent.",
        );
      }
      return { action, apply, marketId, openInterestCap };
    }
    case "custody-cap":
      return {
        action,
        apply,
        cap: wholeNumber("CAP", settings.CAP, U64_MAX),
        stage:
          settings.STAGE === undefined || settings.STAGE === ""
            ? null
            : Number(wholeNumber("STAGE", settings.STAGE, 255n)),
      };
    case "inbox-skip": {
      const depositor = settings.DEPOSITOR ?? "";
      if (!/^[1-9A-HJ-NP-Za-km-z]{32,44}$/.test(depositor)) {
        throw new Error(
          `Set DEPOSITOR to the public key of the stuck record's depositor${depositor ? `, not ${depositor}` : ""}. Nothing was sent.`,
        );
      }
      return { action, apply, depositor };
    }
    case "sizing":
      return { action, apply, settings: sizingOf(settings) };
  }
}
