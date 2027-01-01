// An authenticator app for the specs: the code for a secret, as the server
// has it (`auth/totp.rs`): SHA-1, six digits, 30 seconds. The server accepts
// one step either way, and each step only once, so a test signs in with the
// `next` code after it has used the present one.

import { createHmac } from "node:crypto";

function decode(base32: string): Buffer {
  const bits = [...base32.replace(/\s/g, "")]
    .map((letter) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(letter).toString(2).padStart(5, "0"))
    .join("");
  return Buffer.from((bits.match(/.{8}/g) ?? []).map((byte) => parseInt(byte, 2)));
}

export function codeFor(secret: string, when: "now" | "next" = "now"): string {
  const step = Buffer.alloc(8);
  step.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + (when === "next" ? 1 : 0)));
  const mac = createHmac("sha1", decode(secret)).update(step).digest();
  const number = mac.readUInt32BE(mac[mac.length - 1] & 15) & 0x7fffffff;
  return String(number % 1_000_000).padStart(6, "0");
}

/** Six digits that are the code for none of the steps the server would take. */
export function wrongCodeFor(secret: string): string {
  const right = [codeFor(secret), codeFor(secret, "next")];
  return ["000000", "111111", "222222"].find((code) => !right.includes(code))!;
}
