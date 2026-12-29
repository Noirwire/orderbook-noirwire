/** What the stories read of the claim book, the one account that holds every deposit claim. */
import type { PublicKey } from "@solana/web3.js";
import {
  InboxInstructionsV4,
  claimOf,
  decodeClaimBook,
} from "../../sdk/dist/index.js";
import { PROGRAM_ID, throughThePort } from "../support";

export const claimBookAddress = new InboxInstructionsV4(PROGRAM_ID).claimBook;

export const claimBookOnChain = async () =>
  decodeClaimBook(await throughThePort(claimBookAddress));

/** What the book owes `depositor` as `[depositor, amount, records]`, or null where it holds no entry for it. */
export async function claimedBy(depositor: PublicKey) {
  const claim = claimOf(await claimBookOnChain(), depositor);
  return claim && [String(claim.depositor), claim.amount, claim.records];
}
