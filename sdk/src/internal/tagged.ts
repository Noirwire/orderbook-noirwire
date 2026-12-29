import { Reader } from "../bytes.js";

/**
 * A reader over an account's `data`, once it is `length` bytes and opens with `tag`.
 * `what`, when given, names the account in the length error.
 */
export function tagged(
  data: Uint8Array,
  tag: string,
  length: number,
  what?: string,
): Reader {
  if (data.length !== length) {
    const of = what === undefined ? "" : ` of ${what} data`;
    throw new Error(`expected ${length} bytes${of}, got ${data.length}`);
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== tag) {
    throw new Error(`expected a ${JSON.stringify(tag)} account`);
  }
  return reader;
}
