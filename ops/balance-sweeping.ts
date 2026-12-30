/**
 * What the balance sweep decides, apart from the network so it can be checked
 * without one: whose token balance it looks at, where each balance stands,
 * what it sends for which owner, and what that costs its payer.
 *
 * The program pays a withdrawal only into the owner's token account inside the
 * rollup, which shows there only while the owner's balance is delegated to
 * this rollup. The token program lets any payer create any owner's balance and
 * delegate it to any validator, with no signature of the owner, and only the
 * rollup that holds a delegation can undo it. So a stranger who delegates an
 * owner's balance elsewhere first leaves that seat with nowhere to be paid.
 * The sweep claims first: it makes and delegates to this rollup the balance of
 * every seat owner who has none, the same steps an exit takes
 * (`rollupBalanceTransaction`), paid by the operator's wallet.
 */
import { PublicKey, type Connection } from "@solana/web3.js";
import { ACCOUNT_SIZE, getAssociatedTokenAddressSync } from "@solana/spl-token";
import {
  DelegationStatus,
  delegationRecordPdaFromDelegatedAccount,
  deriveEphemeralAta,
  parseDelegationRecordAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  FEE_SEAT,
  INSURANCE_SEAT,
  decodeLedger,
  rollupBalanceStep,
  type CustodyVisibility,
} from "../sdk/dist/index.js";
import { applyRequested } from "./administering";
import { retried } from "./sending";

type Settings = Record<string, string | undefined>;

/** A seat's status while it is held. */
const SEAT_OPEN = 1;

/** The bytes of each account the sweep pays the rent of: the owner's balance, the delegation program's record and metadata of it (`docs/SOAK.md`), and the owner's token account. */
const BALANCE_BYTES = 72;
const DELEGATION_RECORD_BYTES = 96;
const DELEGATION_METADATA_BYTES = 125;

/** What one signature costs on Solana. Every transaction the sweep sends has one, its payer's. */
const SIGNATURE_FEE_LAMPORTS = 5_000n;

/** The most owners one transaction carries: three balances made from nothing take 1,091 of a transaction's 1,232 bytes, and a fourth does not fit. */
export const OWNERS_PER_SEND = 3;

/** Three accounts are read for each owner, and a read takes 100 at the most. */
const OWNERS_PER_READ = 33;

/** What was asked for. The paying wallet's key file is kept only when the run sends, so a dry run loads no key. */
export type SweepRequest = { ownersFile: string | null } & (
  { apply: false; keyFile: null } | { apply: true; keyFile: string }
);

/** What was asked for: a dry run unless APPLY=yes, which needs the paying wallet's key. */
export function sweepRequest(settings: Settings): SweepRequest {
  const ownersFile = settings.OWNERS || null;
  if (!applyRequested(settings)) {
    return { apply: false, keyFile: null, ownersFile };
  }
  const keyFile = settings.KEYFILE;
  if (!keyFile) {
    throw new Error(
      "Set KEYFILE to the key file of the wallet that pays for the balances: any wallet holding the SOL the dry run names. Nothing was sent.",
    );
  }
  return { apply: true, keyFile, ownersFile };
}

/** The owners of the ledger's held seats, read at the exchange's layout. The fee seat and the insurance seat are the exchange's own and pay out to nobody. */
export function seatOwnersOf(
  ledger: Uint8Array,
  exchangeLayout: number,
): PublicKey[] {
  return decodeLedger(ledger, exchangeLayout).seats.flatMap((seat, index) =>
    index === FEE_SEAT || index === INSURANCE_SEAT || seat.status !== SEAT_OPEN
      ? []
      : [seat.owner],
  );
}

const distinct = (owners: PublicKey[]): PublicKey[] => [
  ...new Map(owners.map((owner) => [owner.toBase58(), owner])).values(),
];

/** The public keys in the owners file `file` holds as `text`, one a line; blank lines and spaces around a key are ignored. */
export function ownersInFile(text: string, file: string): PublicKey[] {
  const owners = text.split("\n").flatMap((line, at) => {
    const written = line.trim();
    if (written === "") return [];
    try {
      return [new PublicKey(written)];
    } catch {
      throw new Error(
        `Line ${at + 1} of ${file} is not a public key: ${written}. Nothing was sent.`,
      );
    }
  });
  if (owners.length === 0) {
    throw new Error(`${file} names no owner. Nothing was sent.`);
  }
  return distinct(owners);
}

/**
 * The owners to sweep and where they came from: the ledger's where this
 * endpoint serves it, the file's where one is given, their union when both
 * are. The ledger is sealed, and the hosted rollup serves it to nobody, so on
 * mainnet the owners come from the file.
 */
export function ownersToSweep(
  fromLedger: PublicKey[] | null,
  fromFile: { file: string; owners: PublicKey[] } | null,
): { owners: PublicKey[]; source: string } {
  if (fromFile === null) {
    if (fromLedger === null) {
      throw new Error(
        "The ledger is sealed from this endpoint, so its seat owners cannot be read here. Give OWNERS=<a file of the owners' public keys, one a line>. Nothing was sent.",
      );
    }
    return {
      owners: distinct(fromLedger),
      source: `${fromLedger.length} from the ledger`,
    };
  }
  const filed = `${fromFile.owners.length} from OWNERS (${fromFile.file})`;
  if (fromLedger === null) {
    return {
      owners: fromFile.owners,
      source: `${filed}: the ledger is sealed from this endpoint`,
    };
  }
  const owners = distinct([...fromLedger, ...fromFile.owners]);
  return {
    owners,
    source: `${owners.length} in all, the union of ${fromLedger.length} from the ledger and ${filed}`,
  };
}

/** What Solana shows of an owner's balance: whether it exists, the validator it is delegated to, and whether the owner's token account exists. */
export type BalanceRead = {
  owner: PublicKey;
  balanceExists: boolean;
  delegatedTo: PublicKey | null;
  tokenAccountExists: boolean;
};

/** Each owner's balance, the delegation record of it and its token account, read from Solana a batch at a time. */
export async function balanceReads(
  solana: Pick<Connection, "getMultipleAccountsInfo">,
  owners: PublicKey[],
  mint: PublicKey,
): Promise<BalanceRead[]> {
  const reads: BalanceRead[] = [];
  for (let at = 0; at < owners.length; at += OWNERS_PER_READ) {
    const some = owners.slice(at, at + OWNERS_PER_READ);
    const addresses = some.flatMap((owner) => {
      const balance = deriveEphemeralAta(owner, mint)[0];
      return [
        balance,
        delegationRecordPdaFromDelegatedAccount(balance),
        getAssociatedTokenAddressSync(mint, owner, true),
      ];
    });
    const found = await retried(() =>
      solana.getMultipleAccountsInfo(addresses),
    );
    some.forEach((owner, index) => {
      const record = parseDelegationRecordAccount(found[index * 3 + 1]);
      reads.push({
        owner,
        balanceExists: found[index * 3] !== null,
        delegatedTo:
          record.status === DelegationStatus.Delegated
            ? record.validator
            : null,
        tokenAccountExists: found[index * 3 + 2] !== null,
      });
    });
  }
  return reads;
}

/** Where an owner's balance stands: delegated to this rollup, never made, made but undelegated on Solana, or delegated to another rollup. */
export type Standing = "ours" | "absent" | "undelegated" | "elsewhere";

export function standingOf(read: BalanceRead, validator: PublicKey): Standing {
  if (read.delegatedTo && !read.delegatedTo.equals(validator)) {
    return "elsewhere";
  }
  const step = rollupBalanceStep(
    read.balanceExists,
    read.delegatedTo,
    validator,
  );
  if (step === "wait") return "ours";
  return step === "create" ? "absent" : "undelegated";
}

/** The rent, in lamports, of each account the sweep pays for, as the network asks it now. */
export type SweepRents = {
  balance: bigint;
  record: bigint;
  metadata: bigint;
  tokenAccount: bigint;
};

export async function sweepRents(
  solana: Pick<Connection, "getMinimumBalanceForRentExemption">,
): Promise<SweepRents> {
  const rent = async (bytes: number) =>
    BigInt(
      await retried(() => solana.getMinimumBalanceForRentExemption(bytes)),
    );
  return {
    balance: await rent(BALANCE_BYTES),
    record: await rent(DELEGATION_RECORD_BYTES),
    metadata: await rent(DELEGATION_METADATA_BYTES),
    tokenAccount: await rent(ACCOUNT_SIZE),
  };
}

export type PlannedRead = BalanceRead & {
  standing: Standing;
  /** The rent its steps cost the payer. */
  lamports: bigint;
};

export type SweepPlan = {
  reads: PlannedRead[];
  /** The owners sent for, one transaction's worth each: the absent and the undelegated. */
  batches: PlannedRead[][];
  /** Owners whose balance another rollup holds: nothing is sent for them. */
  rescue: PlannedRead[];
  /** What the whole sweep costs its payer: the rent of what it makes and a fee a transaction. */
  lamports: bigint;
  fees: bigint;
};

function rentFor(
  read: BalanceRead,
  standing: Standing,
  rents: SweepRents,
): bigint {
  const delegation = rents.record + rents.metadata;
  if (standing === "undelegated") return delegation;
  if (standing !== "absent") return 0n;
  return (
    rents.balance +
    delegation +
    (read.tokenAccountExists ? 0n : rents.tokenAccount)
  );
}

/** What the sweep sends for each owner, in transactions of `OWNERS_PER_SEND`, and what it costs. */
export function sweepPlan(
  reads: BalanceRead[],
  validator: PublicKey,
  rents: SweepRents,
): SweepPlan {
  const planned = reads.map((read) => {
    const standing = standingOf(read, validator);
    return { ...read, standing, lamports: rentFor(read, standing, rents) };
  });
  const sent = planned.filter(
    ({ standing }) => standing === "absent" || standing === "undelegated",
  );
  const batches: PlannedRead[][] = [];
  for (let at = 0; at < sent.length; at += OWNERS_PER_SEND) {
    batches.push(sent.slice(at, at + OWNERS_PER_SEND));
  }
  const fees = BigInt(batches.length) * SIGNATURE_FEE_LAMPORTS;
  return {
    reads: planned,
    batches,
    rescue: planned.filter(({ standing }) => standing === "elsewhere"),
    lamports: planned.reduce((sum, { lamports }) => sum + lamports, fees),
    fees,
  };
}

const sol = (lamports: bigint) =>
  `${lamports / 1_000_000_000n}.${(lamports % 1_000_000_000n).toString().padStart(9, "0")}`;

const plural = (count: number, one: string) =>
  `${count} ${one}${count === 1 ? "" : "s"}`;

function ownerLine({ owner, standing, lamports, delegatedTo }: PlannedRead) {
  const said = {
    ours: "ours: delegated to this rollup",
    absent: `absent: made and delegated to this rollup, ${sol(lamports)} SOL`,
    undelegated: `undelegated on Solana: delegated to this rollup, ${sol(lamports)} SOL`,
    elsewhere: `delegated elsewhere, to ${delegatedTo?.toBase58()}: needs rescue, nothing is sent for it`,
  }[standing];
  return `${owner.toBase58()} ${said}`;
}

/** What a run prints, as label and text: a line an owner, what it sends, what that costs and who needs a rescue. */
export function sweepLines(plan: SweepPlan): [string, string][] {
  const sent = plan.batches.flat().length;
  const lines: [string, string][] = plan.reads.map((read) => [
    "owner",
    ownerLine(read),
  ]);
  lines.push([
    "to send",
    sent === 0
      ? "nothing: every balance is delegated to this rollup" +
        (plan.rescue.length > 0 ? " or needs rescue" : "")
      : `${plural(sent, "owner")} in ${plural(plan.batches.length, "transaction")}`,
  ]);
  lines.push([
    "cost",
    `${sol(plan.lamports)} SOL (${plan.lamports} lamports)` +
      (sent === 0
        ? ""
        : `: the rent of what is made and ${plan.fees} lamports of fees`),
  ]);
  if (plan.rescue.length > 0) {
    lines.push([
      "needs rescue",
      `${plural(plan.rescue.length, "owner")}, whose balance another rollup holds: ${plan.rescue.map(({ owner }) => owner.toBase58()).join(", ")}`,
    ]);
  }
  return lines;
}

/** Why the sweep must not make balances on this exchange, or null: with sealed custody an owner's balance is made sealed by its own first deposit, and the sweep's would be public. */
export function sealedSweepRefusal(
  visibility: CustodyVisibility,
): string | null {
  return visibility === "public"
    ? null
    : "This exchange's custody is sealed: an owner's balance here is made sealed by the owner's first deposit, and the sweep would make it public. Nothing was sent.";
}

/** Why the payer cannot pay for the sweep, or null. */
export function payerShortfall(
  payer: PublicKey,
  held: bigint,
  needed: bigint,
): string | null {
  return held >= needed
    ? null
    : `${payer.toBase58()} holds ${held} lamports on Solana, short of the ${needed} the sweep costs. Send it the difference and run this again. Nothing was sent.`;
}
