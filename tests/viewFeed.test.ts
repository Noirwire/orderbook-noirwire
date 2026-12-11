import { expect } from "chai";
import { Keypair } from "@solana/web3.js";
import {
  ACCOUNT_LEN,
  ACCOUNT_TAG,
  ViewFeed,
  type Socket,
} from "../sdk/dist/index.js";
import { sleep } from "../ops/sending";

describe("the view feed", () => {
  const feed = () =>
    new ViewFeed(
      () => {
        throw new Error("no connection is needed");
      },
      Keypair.generate().publicKey,
      () => ({}) as Socket,
    );

  it("waits a negative time without a process warning", async () => {
    const warnings: string[] = [];
    const onWarning = (warning: Error) => warnings.push(warning.name);
    process.on("warning", onWarning);
    try {
      await feed().changed(0, -0.0235);
      await sleep(50);
    } finally {
      process.off("warning", onWarning);
    }
    expect(warnings).to.not.include("TimeoutNegativeWarning");
  });

  it("resolves at once when the state moved on", async () => {
    await feed().changed(-1, 60_000);
  });

  it("reconnects instead of throwing on a notification that is not a view", async () => {
    const sockets: Socket[] = [];
    const subject = new ViewFeed(
      () =>
        ({
          rpcEndpoint: "https://rpc.example",
          getAccountInfoAndContext: () => new Promise(() => {}),
        }) as never,
      Keypair.generate().publicKey,
      () => {
        const socket = {
          send() {},
          close() {},
          onopen: null,
          onmessage: null,
          onclose: null,
          onerror: null,
        } as Socket;
        sockets.push(socket);
        return socket;
      },
    );
    subject.start();
    try {
      const notification = JSON.stringify({
        method: "accountNotification",
        params: {
          result: {
            context: { slot: 1 },
            value: { data: [Buffer.alloc(12).toString("base64")] },
          },
        },
      });
      expect(() =>
        sockets[0].onmessage?.({ data: notification }),
      ).to.not.throw();
      expect(subject.latest).to.equal(undefined);
      expect(subject.version).to.equal(0);
      await sleep(400);
      expect(sockets).to.have.length(2);
    } finally {
      subject.stop();
    }
  });

  describe("when every notification fails to decode", () => {
    const viewData = () => {
      const data = new Uint8Array(ACCOUNT_LEN.view);
      data.set(new TextEncoder().encode(ACCOUNT_TAG.view));
      return data;
    };
    const notificationOf = (data: Uint8Array) =>
      JSON.stringify({
        method: "accountNotification",
        params: {
          result: {
            context: { slot: 1 },
            value: { data: [Buffer.from(data).toString("base64")] },
          },
        },
      });
    const confirmed = JSON.stringify({ id: 1, result: 7 });
    const settle = () => new Promise((resolve) => setImmediate(resolve));

    const run = async (rounds: ("good" | "bad")[]) => {
      const sockets: Socket[] = [];
      const delays: number[] = [];
      const realSetTimeout = globalThis.setTimeout;
      const timers: (() => void)[] = [];
      globalThis.setTimeout = ((fn: () => void, ms?: number) => {
        delays.push(ms as number);
        timers.push(fn);
        return {} as ReturnType<typeof setTimeout>;
      }) as unknown as typeof setTimeout;
      const subject = new ViewFeed(
        () =>
          ({
            rpcEndpoint: "https://rpc.example",
            getAccountInfoAndContext: async () => ({
              context: { slot: 1 },
              value: { data: viewData() },
            }),
          }) as never,
        Keypair.generate().publicKey,
        () => {
          const socket = {
            send() {},
            close() {},
            onopen: null,
            onmessage: null,
            onclose: null,
            onerror: null,
          } as Socket;
          sockets.push(socket);
          return socket;
        },
      );
      try {
        subject.start();
        for (const [at, round] of rounds.entries()) {
          sockets[at].onmessage?.({ data: confirmed });
          await settle();
          if (round === "good") {
            sockets[at].onmessage?.({ data: notificationOf(viewData()) });
          }
          sockets[at].onmessage?.({
            data: notificationOf(new Uint8Array(12)),
          });
          timers.pop()?.();
        }
      } finally {
        subject.stop();
        globalThis.setTimeout = realSetTimeout;
      }
      return delays.filter((ms) => ms >= 250);
    };

    it("backs off instead of retrying at the first delay each time", async () => {
      expect(await run(["bad", "bad", "bad"])).to.deep.equal([250, 500, 1000]);
    });

    it("starts over at the first delay once a notification decodes", async () => {
      expect(await run(["bad", "bad", "good"])).to.deep.equal([250, 500, 250]);
    });
  });
});
