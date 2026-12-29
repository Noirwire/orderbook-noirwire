import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import { permissionPdaFromAccount } from "@magicblock-labs/ephemeral-rollups-sdk";
import type { Addresses } from "../addresses.js";
import type { Writer } from "../bytes.js";
import type { OrderInput } from "../instructions.js";
import { RISK_ROWS_PER_PAGE, type AddressesV4 } from "../v4/accounts.js";
import type { PlaceOrderV4Call } from "../v4/instructions.js";
import { SECRET_LEN } from "./sizes.js";

/** One account an instruction names, with its flags. */
export type Meta = {
  pubkey: PublicKey;
  isSigner: boolean;
  isWritable: boolean;
};

export const signer = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: true,
  isWritable: false,
});
export const payer = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: true,
  isWritable: true,
});
export const writable = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: true,
});
export const readonly = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: false,
});

/** An account the rollup creates or closes with its owner-only permission: the account, then the permission. */
export const sealed = (account: PublicKey): Meta[] => [
  writable(account),
  writable(permissionPdaFromAccount(account)),
];

/** An instruction of `programId` naming `keys`, in order, with `data`. */
export function instructionOf(
  programId: PublicKey,
  keys: Meta[],
  data: Buffer,
): TransactionInstruction {
  return new TransactionInstruction({ programId, keys, data });
}

/** The risk pages named, all read-only but the page `marketId`'s own row is in, when given. */
export function riskPageMetas(
  next: AddressesV4,
  pages: number[],
  marketId?: number,
): Meta[] {
  const own =
    marketId === undefined
      ? undefined
      : Math.floor(marketId / RISK_ROWS_PER_PAGE);
  return pages.map((page) =>
    page === own
      ? writable(next.riskPage(page))
      : readonly(next.riskPage(page)),
  );
}

/** The sidecar and the pool pages `poolPages` names, writable; nothing when it is left out. */
export function poolMetas(next: AddressesV4, poolPages?: number[]): Meta[] {
  if (poolPages === undefined) return [];
  return [
    writable(next.sidecar),
    ...poolPages.map((page) => writable(next.poolPage(page))),
  ];
}

/** The fixed accounts of `place_order_v4`, before its risk pages. */
export function orderAccounts(
  addresses: Addresses,
  next: AddressesV4,
  call: PlaceOrderV4Call,
): Meta[] {
  return [
    signer(call.orderKey),
    writable(addresses.view(call.owner)),
    readonly(addresses.exchange),
    readonly(next.root4),
    writable(addresses.ledger),
    writable(addresses.market(call.marketId)),
    writable(addresses.book(call.marketId)),
    readonly(addresses.priceFeed(call.marketId)),
    writable(addresses.tape(call.marketId)),
    writable(next.stats4),
  ];
}

/** An order's fields, in the order every order call writes them after its own. */
export function writeOrder(writer: Writer, order: OrderInput): Writer {
  return writer
    .u8(order.side)
    .u8(order.orderType)
    .u64(order.price)
    .u64(order.size)
    .fixed(order.secret, SECRET_LEN)
    .bool(order.reduceOnly)
    .i64(order.expiry ?? 0n);
}
