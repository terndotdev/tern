// The certificate the test site signs for itself, as a development server does. Node makes keys
// but no certificates, so its few fields are written out here as DER (RFC 5280). The key and the
// certificate live in the process that made them: neither is written to a file or added to what
// the system trusts.
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";

const DAY_MS = 86_400_000;

function der(tag, ...parts) {
  const body = Buffer.concat(parts);
  if (body.length < 0x80) return Buffer.concat([Buffer.from([tag, body.length]), body]);
  const length = Buffer.from(body.length.toString(16).padStart(body.length > 0xff ? 4 : 2, "0"), "hex");
  return Buffer.concat([Buffer.from([tag, 0x80 | length.length]), length, body]);
}

const sequence = (...parts) => der(0x30, ...parts);
const hex = (text) => Buffer.from(text, "hex");

// Object identifiers, tag and length included.
const ECDSA_WITH_SHA256 = hex("06082a8648ce3d040302");
const COMMON_NAME = hex("0603550403");
const SUBJECT_ALT_NAME = hex("0603551d11");
const EXTENDED_KEY_USAGE = hex("0603551d25");
const SERVER_AUTH = hex("06082b06010505070301");

const time = (date) =>
  der(0x17, Buffer.from(`${date.toISOString().replace(/[-:T]/g, "").slice(2, 14)}Z`));

/// A certificate for `localhost`, `127.0.0.1` and `::1`, good for a week.
/// `spki` is the hash Chromium's `--ignore-certificate-errors-spki-list` takes.
export function selfSigned(now = Date.now()) {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const spki = publicKey.export({ type: "spki", format: "der" });
  const name = sequence(der(0x31, sequence(COMMON_NAME, der(0x0c, Buffer.from("tern sign-in test site")))));
  const names = sequence(
    der(0x82, Buffer.from("localhost")),
    der(0x87, Buffer.from([127, 0, 0, 1])),
    der(0x87, Buffer.concat([Buffer.alloc(15), Buffer.from([1])])),
  );
  const algorithm = sequence(ECDSA_WITH_SHA256);
  const signed = sequence(
    hex("a003020102"), // version 3
    der(0x02, Buffer.concat([Buffer.from([1]), randomBytes(15)])),
    algorithm,
    name,
    sequence(time(new Date(now - DAY_MS)), time(new Date(now + 7 * DAY_MS))),
    name,
    spki,
    der(0xa3, sequence(
      sequence(SUBJECT_ALT_NAME, der(0x04, names)),
      sequence(EXTENDED_KEY_USAGE, der(0x04, sequence(SERVER_AUTH))),
    )),
  );
  const signature = der(0x03, Buffer.from([0]), sign("sha256", signed, privateKey));
  const base64 = sequence(signed, algorithm, signature).toString("base64");
  return {
    key: privateKey.export({ type: "pkcs8", format: "pem" }),
    cert: `-----BEGIN CERTIFICATE-----\n${base64.match(/.{1,64}/g).join("\n")}\n-----END CERTIFICATE-----\n`,
    spki: createHash("sha256").update(spki).digest("base64"),
  };
}
