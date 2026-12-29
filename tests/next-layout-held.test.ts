import { expect } from "chai";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  ACCOUNT_LEN,
  ACCOUNT_TAG,
  InstructionsV4,
  MIGRATION_STEPS_ALL,
  MigrationInstructionsV4,
  type MigrationState,
} from "../sdk/dist/index.js";
import { stepsToSwitch } from "../ops/next-layout-steps";
import { nextAdminRequest } from "../ops/next-admin-request";
import {
  finishingInstructions,
  NEXT_ADMIN_STEPS,
  type AdminContext,
} from "../ops/next-admin-steps";

const PROGRAM_ID = Keypair.generate().publicKey;

/** Everything `run` prints, as one text. */
async function printed(run: () => Promise<unknown>): Promise<string> {
  const lines: string[] = [];
  const log = console.log;
  console.log = (...parts: unknown[]) => void lines.push(parts.join(" "));
  try {
    await run();
  } finally {
    console.log = log;
  }
  return lines.join("\n");
}

describe("the move's decide step", () => {
  it("prints the custody balance it reads at that moment, beside what the meter books", async () => {
    const everyStepDone: MigrationState = {
      header: { tag: "nwmigrat", ready: true, marketId: 0, bump: 255 },
      freezes: 1,
      seats: 2_048,
      perps: 0b11,
      steps: MIGRATION_STEPS_ALL,
      riskPages: 0b111_1111,
      heaps: 0b11,
      exts: 0b11,
      markets: 0,
      poolPages: 0x01fe,
      sidecarRows: 0,
      counted: 2_048,
      booked: 4_200_000n,
      heapCapacity: Array(8).fill(0),
      pageCapacity: Array(8).fill(0),
      pageReserve: Array(8).fill(0),
      clearedTo: Array(8).fill(0),
      cleared: 0b11,
      finished: true,
    };
    let reads = 0;
    const output = await printed(() =>
      stepsToSwitch(
        {
          admin: Keypair.generate().publicKey,
          moves: new MigrationInstructionsV4(),
          request: { activate: false, cap: null, countPerCall: 64 },
          context: {
            created: [0, 1],
            token: { mint: Keypair.generate().publicKey, custodyNonce: 0n },
          },
          io: {
            send: async () => {
              throw new Error("the decide step sends nothing");
            },
            record: async () => null,
            switched: async () => false,
            showInbox: async () => {},
            custodyNow: async () => {
              reads += 1;
              return "7654321 atoms";
            },
            chains: {
              solana: { getAccountInfo: async () => null },
              rollup: { getAccountInfo: async () => null },
            },
          },
        },
        everyStepDone,
      ),
    );
    expect(reads).to.equal(1);
    expect(output).to.match(/custody\s+7654321 atoms/);
    expect(output).to.include("the meter books 4200000 atoms");
  });
});

/** A market account's bytes: its header, ready or not, and nothing else set. */
function marketBytes(ready: boolean): Buffer {
  const data = Buffer.alloc(ACCOUNT_LEN.market);
  Buffer.from(ACCOUNT_TAG.market).copy(data);
  data[8] = ready ? 1 : 0;
  return data;
}

describe("a market creation sent again after the create landed", () => {
  const admin = Keypair.generate().publicKey;
  const context = (ready: boolean) =>
    ({
      signer: admin,
      on: {
        instructions: {
          programId: PROGRAM_ID,
          addresses: { market: () => Keypair.generate().publicKey },
        },
        rollup: {
          getAccountInfo: async () => ({ data: marketBytes(ready) }),
        },
      },
    }) as unknown as AdminContext;
  const request = nextAdminRequest({
    ACTION: "create-market",
    MARKET: "4",
    OPEN_INTEREST_CAP: "1000",
    APPLY: "yes",
  });
  const build = (ready: boolean) =>
    NEXT_ADMIN_STEPS["create-market"].build(context(ready), request as never);

  it("creates nothing again, and finishes the unfinished market restricted to paused", async () => {
    let built: Awaited<ReturnType<typeof build>> = [];
    const output = await printed(async () => {
      built = await build(false);
    });
    const finishing = finishingInstructions(PROGRAM_ID, admin, 4, false);
    expect(built.map(({ data }) => data.toString("hex"))).to.deep.equal(
      finishing.map(({ data }) => data.toString("hex")),
    );
    expect(output).to.include("stopped before finalising it");
  });

  it("is refused once the market is finalised", async () => {
    let refusal = "";
    await build(true).catch((error: Error) => (refusal = error.message));
    expect(refusal).to.match(/exists already and is finalised/);
  });
});

describe("a seat's taker list", () => {
  const owner = Keypair.generate().publicKey;
  const settings = (markets: string) => ({
    ACTION: "seat-access",
    OWNER: owner.toBase58(),
    TAKER_MARKETS: markets,
    BLOCKED: "no",
    APPLY: "yes",
  });

  it("carries the highest listable market id into the instruction's mask", async () => {
    const context = {
      signer: Keypair.generate().publicKey,
      next: new InstructionsV4(PROGRAM_ID),
      root: { homePages: 0 },
    } as unknown as AdminContext;
    let data: Buffer = Buffer.alloc(0);
    await printed(async () => {
      const [instruction] = await NEXT_ADMIN_STEPS["seat-access"].build(
        context,
        nextAdminRequest(settings("0,7")) as never,
      );
      data = instruction.data;
    });
    expect(new PublicKey(data.subarray(8, 40)).toBase58()).to.equal(
      owner.toBase58(),
    );
    expect(data.readBigUInt64LE(40)).to.equal(0b1000_0001n);
  });

  it("refuses every id a seat's list cannot name", () => {
    for (const id of ["8", "9", "10", "55"]) {
      expect(() => nextAdminRequest(settings(id)), id).to.throw(
        /ids 0 to 7 alone/,
      );
    }
  });
});
