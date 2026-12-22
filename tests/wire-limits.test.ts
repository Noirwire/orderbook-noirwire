/**
 * What the local rollup and the local base chain really accept in one
 * transaction: its bytes, its account keys, the account data it loads, its
 * compute limit and its heap request. Every transaction carries a harmless
 * instruction: one compute budget instruction padded with zero bytes for
 * size, a zero lamport transfer from the payer to itself for account counts
 * (the system program ignores accounts past its first two) and compute budget
 * requests. The payer is a throwaway key funded on the local base chain,
 * which the rollup serves from there.
 *
 * Figures that do not move are asserted, so a change of validator is noticed;
 * timing is printed as `WIRE | measurement | value`.
 */
import "./orderbook/exchange-on-solana";
import "./orderbook/set-up";
import { expect } from "chai";
import nacl from "tweetnacl";
import {
  Keypair,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
  VersionedTransaction,
  sendAndConfirmTransaction,
  type AccountMeta,
} from "@solana/web3.js";
import {
  compactU16,
  wireTransaction,
  type MessageFormat,
} from "../sdk/dist/index.js";
import { airdropped, sleep } from "../ops/sending";
import { PROGRAM_ID, rollup, solana } from "./support";

const ROLLUP_URL = "http://127.0.0.1:7799";
const SOLANA_URL = "http://127.0.0.1:8899";
const COMPUTE_BUDGET = new PublicKey(
  "ComputeBudget111111111111111111111111111111",
);
const MEMO_PROGRAM = new PublicKey(
  "MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr",
);
const WAIT_MS = 12_000;
const SIZES = [1232, 1233, 2000, 4096, 8192, 16_384, 32_768, 60_000, 65_535];
const ACCOUNT_COUNTS = [32, 48, 60, 64, 65, 96, 128, 200, 256];
const FORMATS: MessageFormat[] = ["legacy", "v0"];
const MIB = 1_048_576;
const BIG_ACCOUNT_BYTES = 10 * MIB;
const BIG_ACCOUNTS = 6;
const LOADED_DATA_CEILING = 64 * MIB;
const MOST_WRITABLE_WITH_PAYER = 37;

type Outcome = {
  accepted: boolean;
  landed: boolean;
  error: string | null;
  ms: number;
};

type Latest = { blockhash: string; lastValidBlockHeight: number };

const row = (label: string, value: string) =>
  console.log(`      WIRE | ${label} | ${value}`);

const show = (outcome: Outcome) =>
  outcome.landed
    ? `landed in ${outcome.ms} ms`
    : outcome.accepted
      ? `accepted, then ${outcome.error ?? "never seen"} (${outcome.ms} ms)`
      : `refused: ${outcome.error}`;

const landed = (outcome: Outcome) =>
  expect(outcome.landed, show(outcome)).to.equal(true);

const refusedWith = (outcome: Outcome, text: string) => {
  expect(outcome.accepted, show(outcome)).to.equal(false);
  expect(outcome.error, show(outcome)).to.include(text);
};

const failedWith = (outcome: Outcome, text: string) => {
  expect(outcome.accepted, show(outcome)).to.equal(true);
  expect(outcome.error, show(outcome)).to.include(text);
};

async function call(url: string, method: string, params: unknown[]) {
  const response = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const text = await response.text();
  try {
    return JSON.parse(text);
  } catch {
    return {
      error: { message: `HTTP ${response.status}: ${text.slice(0, 200)}` },
    };
  }
}

const errorText = (error: {
  code?: number;
  message?: string;
  data?: unknown;
}) =>
  `${error.code ?? ""} ${error.message ?? ""} ${
    error.data === undefined ? "" : JSON.stringify(error.data).slice(0, 300)
  }`.trim();

async function attempt(url: string, raw: Buffer): Promise<Outcome> {
  const started = Date.now();
  const sent = await call(url, "sendTransaction", [
    raw.toString("base64"),
    { encoding: "base64", skipPreflight: true },
  ]);
  if (sent.error) {
    return {
      accepted: false,
      landed: false,
      error: errorText(sent.error),
      ms: Date.now() - started,
    };
  }
  while (Date.now() - started < WAIT_MS) {
    const status = await call(url, "getSignatureStatuses", [[sent.result]]);
    const value = status.result?.value?.[0];
    if (value && value.confirmationStatus !== "processed") {
      return {
        accepted: true,
        landed: !value.err,
        error: value.err ? JSON.stringify(value.err) : null,
        ms: Date.now() - started,
      };
    }
    await sleep(50);
  }
  return { accepted: true, landed: false, error: null, ms: WAIT_MS };
}

let nonce = 0;

/** A compute unit limit with `bytes` of zero padding after it, and a limit no other has. */
const padded = (bytes: number) => {
  nonce += 1;
  const data = Buffer.alloc(Math.max(5, bytes), 0);
  data[0] = 2;
  data.writeUInt32LE(1_400_000 - nonce, 1);
  return new TransactionInstruction({
    programId: COMPUTE_BUDGET,
    keys: [],
    data,
  });
};

const computeBudget = (discriminator: number, value: number) => {
  const data = Buffer.alloc(5);
  data[0] = discriminator;
  data.writeUInt32LE(value, 1);
  return new TransactionInstruction({
    programId: COMPUTE_BUDGET,
    keys: [],
    data,
  });
};

const requestHeap = (bytes: number) => computeBudget(1, bytes);
const setUnitLimit = (units: number) => computeBudget(2, units);
const setLoadedLimit = (bytes: number) => computeBudget(4, bytes);

const selfTransfer = (payer: PublicKey, extra: AccountMeta[]) => {
  const transfer = SystemProgram.transfer({
    fromPubkey: payer,
    toPubkey: payer,
    lamports: 0,
  });
  return new TransactionInstruction({
    programId: SystemProgram.programId,
    keys: [...transfer.keys, ...extra],
    data: transfer.data,
  });
};

const key = () => Keypair.generate().publicKey;

const metas = (count: number, writable: (index: number) => boolean) =>
  Array.from({ length: count }, (_, index) => ({
    pubkey: key(),
    isSigner: false,
    isWritable: writable(index),
  }));

const readOnly = (addresses: PublicKey[]): AccountMeta[] =>
  addresses.map((pubkey) => ({ pubkey, isSigner: false, isWritable: false }));

const transferData = () => {
  const data = Buffer.alloc(12);
  data.writeUInt32LE(2, 0);
  return data;
};

type HandInstruction = {
  programIdIndex: number;
  accounts: number[];
  data: Buffer;
};

/** A legacy transaction with its keys in the order given, which no compiler would choose. */
function handBuilt(
  payer: Keypair,
  latest: Latest,
  keys: PublicKey[],
  header: [number, number, number],
  instructions: HandInstruction[],
): Buffer {
  const message = Buffer.concat([
    Buffer.from(header),
    compactU16(keys.length),
    ...keys.map((each) => each.toBuffer()),
    new PublicKey(latest.blockhash).toBuffer(),
    compactU16(instructions.length),
    ...instructions.flatMap((each) => [
      Buffer.from([each.programIdIndex]),
      compactU16(each.accounts.length),
      Buffer.from(each.accounts),
      compactU16(each.data.length),
      each.data,
    ]),
  ]);
  const signature = nacl.sign.detached(message, payer.secretKey);
  return Buffer.concat([compactU16(1), Buffer.from(signature), message]);
}

/** A compute budget instruction and padded memo instructions, about `target` bytes in all. */
function beyondTheCap(payer: Keypair, latest: Latest, target: number): Buffer {
  const chunk = 60_000;
  const fixed = 1 + 64 + 3 + 1 + 96 + 32 + 1 + 8;
  const memos = Math.ceil((target - fixed) / (chunk + 5));
  const rest = target - fixed - (memos - 1) * (chunk + 5) - 5;
  return handBuilt(
    payer,
    latest,
    [payer.publicKey, COMPUTE_BUDGET, MEMO_PROGRAM],
    [1, 0, 2],
    [
      {
        programIdIndex: 1,
        accounts: [],
        data: Buffer.from([2, 0x80, 0x84, 0x1e, 0]),
      },
      ...Array.from({ length: memos }, (_, index) => ({
        programIdIndex: 2,
        accounts: [],
        data: Buffer.alloc(index === memos - 1 ? rest : chunk, 97),
      })),
    ],
  );
}

describe("what one transaction can carry", () => {
  const payer = Keypair.generate();
  let rollupHash: Latest;
  let solanaHash: Latest;

  const build = (
    instructions: TransactionInstruction[],
    format: MessageFormat,
    latest: Latest,
  ) => wireTransaction(instructions, payer, [], latest, "rollup", format);

  const sizedTo = (target: number, format: MessageFormat, latest: Latest) => {
    let bytes = Math.max(1, target - 300);
    for (let round = 0; round < 8; round += 1) {
      const raw = build([padded(bytes)], format, latest);
      if (raw.length === target) return raw;
      bytes += target - raw.length;
    }
    throw new Error(`could not size a transaction to ${target} bytes`);
  };

  const refresh = async () => {
    rollupHash = await rollup.getLatestBlockhash("confirmed");
    solanaHash = await solana.getLatestBlockhash("confirmed");
  };

  const toRollup = async (
    format: MessageFormat,
    ...instructions: TransactionInstruction[]
  ) => {
    await refresh();
    return attempt(ROLLUP_URL, build(instructions, format, rollupHash));
  };

  before(async () => {
    await airdropped(solana, payer.publicKey, 10);
    for (let tries = 0; tries < 50; tries += 1) {
      if ((await rollup.getBalance(payer.publicKey)) > 0) break;
      await sleep(200);
    }
    await refresh();
  });

  it("names the validators", async () => {
    const base = await call(SOLANA_URL, "getVersion", []);
    const rolled = await call(ROLLUP_URL, "getVersion", []);
    row("base chain version", JSON.stringify(base.result));
    row("rollup version", JSON.stringify(rolled.result));
    expect(base.result["solana-core"]).to.equal("4.0.3");
    expect(rolled.result["magicblock-core"]).to.equal("0.14.10");
  });

  for (const format of FORMATS) {
    it(`takes ${format} transactions to 65,535 bytes on the rollup`, async () => {
      for (const size of SIZES) {
        await refresh();
        const outcome = await attempt(
          ROLLUP_URL,
          sizedTo(size, format, rollupHash),
        );
        row(`rollup ${format} ${size} bytes`, show(outcome));
        landed(outcome);
      }
    });

    it(`refuses ${format} transactions over one packet on the base chain`, async () => {
      await refresh();
      const fits = await attempt(SOLANA_URL, sizedTo(1232, format, solanaHash));
      row(`base chain ${format} 1232 bytes`, show(fits));
      landed(fits);
      const over = await attempt(SOLANA_URL, sizedTo(1233, format, solanaHash));
      row(`base chain ${format} 1233 bytes`, show(over));
      refusedWith(over, "too large: 1233 bytes (max: 1232 bytes)");
      const wide = await attempt(SOLANA_URL, sizedTo(2000, format, solanaHash));
      row(`base chain ${format} 2000 bytes`, show(wide));
      refusedWith(wide, "too large");
      const huge = await attempt(
        SOLANA_URL,
        sizedTo(65_535, format, solanaHash),
      );
      row(`base chain ${format} 65535 bytes`, show(huge));
      refusedWith(huge, "413");
    });
  }

  it("takes a transaction past 65,535 bytes up to the request body's limit", async () => {
    for (const target of [65_536, 131_072, 524_288, 786_000]) {
      await refresh();
      const raw = beyondTheCap(payer, rollupHash, target);
      const outcome = await attempt(ROLLUP_URL, raw);
      row(
        `rollup legacy ${raw.length} bytes, many instructions`,
        show(outcome),
      );
      expect(outcome.accepted, show(outcome)).to.equal(true);
    }
    await refresh();
    const body = await attempt(
      ROLLUP_URL,
      beyondTheCap(payer, rollupHash, 1_048_576),
    );
    row("rollup legacy 1048576 bytes, many instructions", show(body));
    refusedWith(body, "request body exceed 1MiB limit");
  });

  for (const format of FORMATS) {
    it(`counts the account keys a ${format} transaction may name`, async () => {
      for (const count of ACCOUNT_COUNTS) {
        for (const [name, writable] of [
          ["read-only", () => false],
          ["half writable", (index: number) => index % 2 === 0],
          ["all writable", () => true],
        ] as [string, (index: number) => boolean][]) {
          await refresh();
          const extras = metas(count - 2, writable);
          const raw = build(
            [selfTransfer(payer.publicKey, extras)],
            format,
            rollupHash,
          );
          const named =
            VersionedTransaction.deserialize(raw).message.staticAccountKeys
              .length;
          expect(named).to.equal(count);
          const outcome = await attempt(ROLLUP_URL, raw);
          row(
            `rollup ${format} ${count} keys ${name} (${raw.length} bytes)`,
            show(outcome),
          );
          const writables =
            1 + extras.filter(({ isWritable }) => isWritable).length;
          if (writables > MOST_WRITABLE_WITH_PAYER) {
            refusedWith(
              outcome,
              `unsupported program id index ${writables}; max supported is ${MOST_WRITABLE_WITH_PAYER}`,
            );
          } else if (writables === 1) {
            landed(outcome);
          } else {
            failedWith(outcome, "InvalidWritableAccount");
          }
        }
      }
    });

    it(`finds the most writable accounts a ${format} transaction may name`, async () => {
      let low = 0;
      let high = 255;
      while (high - low > 1) {
        const middle = Math.floor((low + high) / 2);
        await refresh();
        const outcome = await attempt(
          ROLLUP_URL,
          build(
            [
              selfTransfer(
                payer.publicKey,
                metas(middle, () => true),
              ),
            ],
            format,
            rollupHash,
          ),
        );
        if (outcome.accepted) low = middle;
        else high = middle;
      }
      row(
        `rollup ${format} most writable accounts, payer included`,
        `${low + 1}`,
      );
      expect(low + 1).to.equal(MOST_WRITABLE_WITH_PAYER);
      for (const reads of [0, 100, 200]) {
        const outcome = await toRollup(
          format,
          selfTransfer(payer.publicKey, [
            ...metas(low, () => true),
            ...metas(reads, () => false),
          ]),
        );
        row(
          `rollup ${format} ${low + 1} writable and ${reads} read-only`,
          show(outcome),
        );
        failedWith(outcome, "InvalidWritableAccount");
      }
    });
  }

  it("lets the program id sit among the writable keys", async () => {
    for (const writable of [36, 37, 38, 39, 100, 200]) {
      await refresh();
      const raw = handBuilt(
        payer,
        rollupHash,
        [
          payer.publicKey,
          SystemProgram.programId,
          ...Array.from({ length: writable - 1 }, key),
        ],
        [1, 0, 0],
        [{ programIdIndex: 1, accounts: [0, 0], data: transferData() }],
      );
      const outcome = await attempt(ROLLUP_URL, raw);
      row(
        `rollup the system program at index 1, ${writable} writable keys`,
        show(outcome),
      );
      failedWith(outcome, "InvalidWritableAccount");
    }
  });

  describe("accounts the program owns", () => {
    let held: { address: PublicKey; size: number }[] = [];
    let total = 0;

    before(async () => {
      const accounts = await rollup.getProgramAccounts(PROGRAM_ID);
      held = accounts
        .map(({ pubkey, account }) => ({
          address: pubkey,
          size: account.data.length,
        }))
        .sort((a, b) => b.size - a.size);
      total = held.reduce((sum, { size }) => sum + size, 0);
      expect(held.length).to.be.greaterThan(0);
    });

    const reading = () =>
      selfTransfer(
        payer.publicKey,
        readOnly(held.map(({ address }) => address)),
      );

    it("writes to all of them, in either order of keys", async () => {
      const addresses = held.map(({ address }) => address);
      const standard = await toRollup(
        "legacy",
        selfTransfer(
          payer.publicKey,
          addresses.map((pubkey) => ({
            pubkey,
            isSigner: false,
            isWritable: true,
          })),
        ),
      );
      row(
        `rollup ${held.length} of the program's accounts writable`,
        show(standard),
      );
      landed(standard);
      await refresh();
      const programFirst = await attempt(
        ROLLUP_URL,
        handBuilt(
          payer,
          rollupHash,
          [payer.publicKey, SystemProgram.programId, ...addresses],
          [1, 0, 0],
          [
            {
              programIdIndex: 1,
              accounts: [0, 0, ...addresses.map((_, index) => index + 2)],
              data: transferData(),
            },
          ],
        ),
      );
      row(
        `rollup the system program at index 1 among ${held.length} of the program's accounts writable`,
        show(programFirst),
      );
      landed(programFirst);
    });

    it("loads their data read-only, with and without a limit", async () => {
      row(
        "the program's accounts",
        `${held.length} accounts, ${total} bytes (${(total / MIB).toFixed(2)} MiB)`,
      );
      landed(await toRollup("legacy", reading()));
      landed(await toRollup("legacy", setLoadedLimit(total), reading()));
      const short = await toRollup(
        "legacy",
        setLoadedLimit(total - 1),
        reading(),
      );
      row(`rollup all of them, limit ${total - 1}`, show(short));
      failedWith(short, "MaxLoadedAccountsDataSizeExceeded");
      const small = await toRollup("legacy", setLoadedLimit(MIB), reading());
      row("rollup all of them, limit 1 MiB", show(small));
      failedWith(small, "MaxLoadedAccountsDataSizeExceeded");
      const zero = await toRollup("legacy", setLoadedLimit(0), reading());
      row("rollup SetLoadedAccountsDataSizeLimit 0", show(zero));
      failedWith(zero, "InvalidLoadedAccountsDataSizeLimit");
    });
  });

  describe("accounts of 10 MiB on the base chain", () => {
    const big: PublicKey[] = [];
    let smallToo: PublicKey[] = [];

    const make = async (space: number) => {
      const account = Keypair.generate();
      await sendAndConfirmTransaction(
        solana,
        new Transaction().add(
          SystemProgram.createAccount({
            fromPubkey: payer.publicKey,
            newAccountPubkey: account.publicKey,
            lamports: await solana.getMinimumBalanceForRentExemption(space),
            space,
            programId: SystemProgram.programId,
          }),
        ),
        [payer, account],
      );
      return account.publicKey;
    };

    before(async function () {
      this.timeout(300_000);
      const rent =
        await solana.getMinimumBalanceForRentExemption(BIG_ACCOUNT_BYTES);
      await airdropped(
        solana,
        payer.publicKey,
        (BIG_ACCOUNTS + 2) * (rent / 1e9 + 1),
      );
      for (let index = 0; index < BIG_ACCOUNTS; index += 1) {
        big.push(await make(BIG_ACCOUNT_BYTES));
      }
      smallToo = [
        await make(LOADED_DATA_CEILING - BIG_ACCOUNTS * BIG_ACCOUNT_BYTES),
        await make(LOADED_DATA_CEILING - BIG_ACCOUNTS * BIG_ACCOUNT_BYTES + 1),
      ];
      const everything = [...big, ...smallToo];
      const served = async () =>
        (
          await Promise.all(
            everything.map((address) => rollup.getAccountInfo(address)),
          )
        ).filter((account) => account && account.data.length > 0).length;
      row(
        "the rollup serves these accounts, with their data",
        `${await served()} of ${everything.length}`,
      );
      expect(await served()).to.equal(everything.length);
    });

    const onRollup = (
      addresses: PublicKey[],
      ...extra: TransactionInstruction[]
    ) =>
      toRollup(
        "legacy",
        ...extra,
        selfTransfer(payer.publicKey, readOnly(addresses)),
      );

    it("holds the rollup to 64 MiB of loaded data, with or without a limit", async () => {
      const tenMiB = await onRollup(big.slice(0, 1), setLoadedLimit(MIB));
      row("rollup 1 account of 10 MiB, limit 1 MiB", show(tenMiB));
      failedWith(tenMiB, "MaxLoadedAccountsDataSizeExceeded");
      landed(
        await onRollup(big.slice(0, 1), setLoadedLimit(BIG_ACCOUNT_BYTES)),
      );
      const six = await onRollup(big);
      row("rollup 6 accounts, 60 MiB, no limit", show(six));
      landed(six);
      const exact = await onRollup([...big, smallToo[0]]);
      row("rollup exactly 64 MiB, no limit", show(exact));
      landed(exact);
      const over = await onRollup([...big, smallToo[1]]);
      row("rollup 64 MiB and one byte, no limit", show(over));
      failedWith(over, "MaxLoadedAccountsDataSizeExceeded");
      for (const limit of [LOADED_DATA_CEILING, 0xffffffff]) {
        const limited = await onRollup(
          [...big, smallToo[1]],
          setLoadedLimit(limit),
        );
        row(`rollup 64 MiB and one byte, limit ${limit}`, show(limited));
        failedWith(limited, "MaxLoadedAccountsDataSizeExceeded");
      }
      const exactLimited = await onRollup(
        [...big, smallToo[0]],
        setLoadedLimit(LOADED_DATA_CEILING),
      );
      row("rollup exactly 64 MiB, limit 64 MiB", show(exactLimited));
      landed(exactLimited);
    });

    it("holds the base chain to 64 MiB, counting its program accounts too", async () => {
      await refresh();
      const onBase = (addresses: PublicKey[]) =>
        attempt(
          SOLANA_URL,
          build(
            [selfTransfer(payer.publicKey, readOnly(addresses))],
            "legacy",
            solanaHash,
          ),
        );
      const six = await onBase(big);
      row("base chain 6 accounts, 60 MiB, no limit", show(six));
      landed(six);
      const exact = await onBase([...big, smallToo[0]]);
      row("base chain exactly 64 MiB, no limit", show(exact));
      failedWith(exact, "MaxLoadedAccountsDataSizeExceeded");
      const over = await onBase([...big, smallToo[1]]);
      row("base chain 64 MiB and one byte, no limit", show(over));
      failedWith(over, "MaxLoadedAccountsDataSizeExceeded");
    });
  });

  it("takes the compute unit limits and heap frames the rollup is asked for", async () => {
    for (const units of [
      200_000, 1_400_000, 1_400_001, 2_000_000, 0xffffffff,
    ]) {
      const outcome = await toRollup(
        "legacy",
        setUnitLimit(units),
        selfTransfer(payer.publicKey, []),
      );
      row(`rollup SetComputeUnitLimit ${units}`, show(outcome));
      landed(outcome);
    }
    for (const kib of [32, 64, 128, 256]) {
      const outcome = await toRollup(
        "legacy",
        requestHeap(kib * 1024),
        selfTransfer(payer.publicKey, []),
      );
      row(`rollup RequestHeapFrame ${kib} KiB`, show(outcome));
      landed(outcome);
    }
    for (const bytes of [256 * 1024 + 1024, 1025, 16 * 1024]) {
      const outcome = await toRollup(
        "legacy",
        requestHeap(bytes),
        selfTransfer(payer.publicKey, []),
      );
      row(`rollup RequestHeapFrame ${bytes} bytes`, show(outcome));
      failedWith(outcome, "InvalidInstructionData");
    }
    await refresh();
    for (const kib of [32, 64, 256]) {
      const outcome = await attempt(
        SOLANA_URL,
        build(
          [requestHeap(kib * 1024), selfTransfer(payer.publicKey, [])],
          "legacy",
          solanaHash,
        ),
      );
      row(`base chain RequestHeapFrame ${kib} KiB`, show(outcome));
      landed(outcome);
    }
  });
});
