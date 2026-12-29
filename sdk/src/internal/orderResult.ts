import type { OrderResult } from "../accounts.js";
import type { Reader } from "../bytes.js";

/** One order result as the program writes it, `ORDER_RESULT_LEN` bytes, leaving the reader after it. */
export function orderResult(reader: Reader): OrderResult {
  const result = {
    clientOrderId: reader.u64(),
    orderSeq: reader.u64(),
    filled: reader.u64(),
    filledNotional: reader.u64(),
    rested: reader.u64(),
    cancelled: reader.u64(),
    fee: reader.u64(),
    kind: reader.u8(),
    status: reader.u8(),
    code: reader.u16(),
  };
  reader.skip(4);
  return result;
}
