// Static project selection ported from the pinned upstream easProjectId.ts.
// Workspace config files are read as text and never executed.
import { closeSync, constants, fstatSync, openSync, readSync, opendirSync } from "node:fs";
import { join } from "node:path";

const CONFIG_FILES = [
  "app.config.ts",
  "app.config.mts",
  "app.config.js",
  "app.config.mjs",
  "app.config.cjs",
];
const JSON_CONFIG_FILES = ["app.config.json", "app.json"];
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
// Only accept a quoted UUID as the whole value, followed by a separator or EOF.
// Consume comments whole so separators inside them cannot end the entry;
// an operator can follow a line break or comment.
const QUOTED_PROJECT_ID =
  /\bprojectId["']?\s*:\s*["'`]([^"'`\n]*)["'`](?=(?:\s|\/\/[^\n\r\u2028\u2029]*(?:[\n\r\u2028\u2029]|$)|\/\*(?:[^*]|\*(?!\/))*\*\/)*(?:[,;})\]]|$))/gi;
const PROJECT_ID_MENTION = /\bprojectId\b/gi;
// Reading a config is linear in its size per entry; one this large is not an
// app config but a file made to keep the server busy.
const MAX_CONFIG_LENGTH = 256 * 1024;
// Each entry is read against the rest of the file, so a file with many is
// quadratic; an app config mentions its project a few times at most.
const MAX_MENTIONS = 32;

// A later spread at any depth can replace an entry through an enclosing object.
// Assignments can replace the config from anywhere; Object.assign names its call
// before either argument.
const SPREAD_LATER = /\.\.\./;
// Space, a comment, or an opening parenthesis: what may sit between `...`
// and the thing spread. Sticky, so the scan moves through the file once.
const SPREAD_FILLER = /(?:\s+|\/\/[^\n\r\u2028\u2029]*|\/\*(?:[^*]|\*(?!\/))*\*\/|\()/y;
// `config`'s `extra` and `extra.eas` entries, the holders of the Expo project id
// (dotted, optional-chained or in brackets).
const EXTRA_OF_CONFIG = String.raw`config(?:\s*\??\.\s*extra|\s*(?:\?\.)?\s*\[\s*["'\x60]extra["'\x60]\s*\])`;
const EAS_OF_CONFIG =
  EXTRA_OF_CONFIG + String.raw`(?:\s*\??\.\s*eas|\s*(?:\?\.)?\s*\[\s*["'\x60]eas["'\x60]\s*\])`;
// The holder, and nothing more of it: no further property, call or operator
// (`?? {}` keeps it, so it may follow).
const HOLDER_END = String.raw`(?![\p{ID_Continue}$\u200c\u200d\\]|\s*(?:[.\[(]|\?(?!\?)))`;
const HOLDER_AT = {
  extra: new RegExp(EXTRA_OF_CONFIG + HOLDER_END, "uy"),
  eas: new RegExp(EAS_OF_CONFIG + HOLDER_END, "uy"),
};
// `config` and no more of it: not an identifier continuing (`$`, Unicode
// letters and a `\u` escape do, where `\b` would not), nor a property.
const CONFIG_AT = new RegExp("config" + HOLDER_END, "uy");
// A part of `config` other than `extra`, such as `config.ios`; the last name is
// captured. Spread at the top it could bring its own `extra` (`...config.preview`).
const CONFIG_PART_AT = new RegExp(
  String.raw`config(?:\s*\??\.\s*(?!extra(?![\p{ID_Continue}$]))([\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*))+` +
    HOLDER_END,
  "uy",
);
// So a part keeps the id only as the first item of the object or array entry it
// names (`ios: { ...config.ios`, `plugins: [...config.plugins`); the key is captured.
const PART_OPENER =
  /(?<=[{,]\s*["']?([\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*)["']?\s*:\s*[[{]\s*)/uy;

/**
 * Only Expo's `config`, its own `extra`/`extra.eas`, and parts kept in their own entry can
 * preserve app.json's id. Other spreads may replace it; no spreads leaves inheritance unclear.
 * Skip comments whole after spreads to keep scanning linear.
 */
const staticConfigUse = source => {
  let spreads = 0;
  let at = 0;
  for (;;) {
    const next = source.indexOf("...", at);
    if (next === -1) return spreads > 0 ? "spreads" : "unclear";
    at = next + 3;
    for (;;) {
      SPREAD_FILLER.lastIndex = at;
      const filler = SPREAD_FILLER.exec(source);
      if (!filler) break;
      at += filler[0].length;
    }
    CONFIG_AT.lastIndex = at;
    if (CONFIG_AT.test(source)) {
      spreads++;
      continue;
    }
    CONFIG_PART_AT.lastIndex = at;
    const part = CONFIG_PART_AT.exec(source);
    PART_OPENER.lastIndex = next;
    const opener = part && PART_OPENER.exec(source);
    // Expo reads a returned `expo` entry as the whole config.
    if (opener && opener[1] === part[1] && opener[1] !== "expo") continue;
    HOLDER_AT.extra.lastIndex = at;
    HOLDER_AT.eas.lastIndex = at;
    if (!HOLDER_AT.extra.test(source) && !HOLDER_AT.eas.test(source)) return "replaces";
  }
};
const ASSIGNS_OVER = /\bObject\s*\.\s*assign\b|\bassign\s*\(/;
// A config may replace its entry or itself from where this scan cannot read:
// assigning `.extra` or `.eas` (dotted or bracketed), a `delete`, or a file it
// requires or imports. Typing it as `import('expo/config').ConfigContext`, in a
// comment or not, loads only Expo's own module.
const REPLACES_HOLDER =
  /(?:\.\s*(?:extra|eas)|\[\s*["'`](?:extra|eas)["'`]\s*\])\s*=(?!=)|\bdelete\b|\brequire\s*\(|\bimport\s*\((?!\s*(["'])expo\/config\1\s*\)\s*\.\s*[A-Z])/;
// An `extra`/`eas` object must start by spreading the matching `config` entry to keep app.json's id.
// Spreading the whole config there puts the id elsewhere; shorthand entries replace it too.
// Stop reading once entries exceed MAX_MENTIONS.
const EXTRA_OR_EAS = /(?:\b(extra|eas)|["'`](extra|eas)["'`]\s*\]?)\s*:\s*/g;
const SHORTHAND_EXTRA_OR_EAS = /(?<![.\p{ID_Continue}$])(?:extra|eas)\s*(?=[,}])/u;
const keepsStaticExtra = source => {
  if (SHORTHAND_EXTRA_OR_EAS.test(source)) return false;
  let entries = 0;
  for (const entry of source.matchAll(EXTRA_OR_EAS)) {
    if (++entries > MAX_MENTIONS) return false;
    const holder = HOLDER_AT[entry[1] ?? entry[2]];
    let at = entry.index + entry[0].length;
    if (source[at] !== "{") return false;
    at++;
    for (;;) {
      SPREAD_FILLER.lastIndex = at;
      const filler = SPREAD_FILLER.exec(source);
      if (!filler) break;
      at += filler[0].length;
    }
    if (!source.startsWith("...", at)) return false;
    at += 3;
    for (;;) {
      SPREAD_FILLER.lastIndex = at;
      const filler = SPREAD_FILLER.exec(source);
      if (!filler) break;
      at += filler[0].length;
    }
    holder.lastIndex = at;
    if (!holder.test(source)) return false;
  }
  return true;
};


function readConfig(file) {
  let fd;
  try {
    fd = openSync(file, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0));
    if (!fstatSync(fd).isFile()) return null;
    const data = Buffer.alloc(MAX_CONFIG_LENGTH + 1);
    let length = 0;
    while (length < data.length) {
      const count = readSync(fd, data, length, data.length - length);
      if (count === 0) break;
      length += count;
    }
    return length > MAX_CONFIG_LENGTH ? null : data.subarray(0, length).toString("utf8");
  } catch (error) {
    return error?.code === "ENOENT" ? undefined : null;
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

function idsIn(directory) {
  const ids = [];
  for (const file of CONFIG_FILES) {
    const source = readConfig(join(directory, file));
    if (source === undefined) continue;
    if (source === null) return null;
    const mentions = source.match(PROJECT_ID_MENTION)?.length ?? 0;
    if (mentions > MAX_MENTIONS) return null;
    const entries = [...source.matchAll(QUOTED_PROJECT_ID)];
    const quoted = entries.map(match => match[1]);
    if (quoted.length !== mentions || quoted.some(id => id.includes("${"))
      || ASSIGNS_OVER.test(source) || REPLACES_HOLDER.test(source)
      || entries.some(match => SPREAD_LATER.test(source.slice(match.index + match[0].length)))) {
      return null;
    }
    if (!quoted.some(id => UUID.test(id)) && (staticConfigUse(source) !== "spreads" || !keepsStaticExtra(source))) {
      return null;
    }
    ids.push(...quoted.filter(id => UUID.test(id)));
    break;
  }
  for (const file of JSON_CONFIG_FILES) {
    const source = readConfig(join(directory, file));
    if (source === undefined) continue;
    if (source === null) return null;
    const config = JSON.parse(source);
    const id = (config.expo ?? config).extra?.eas?.projectId;
    if (id !== undefined) {
      if (typeof id !== "string" || !UUID.test(id)) return null;
      ids.push(id);
    }
    break;
  }
  return ids;
}

function projectId(root) {
  const directories = [root];
  for (const group of ["apps", "packages"]) {
    const path = join(root, group);
    let directory;
    try {
      directory = opendirSync(path);
    } catch (error) {
      if (error?.code === "ENOENT") continue;
      return null;
    }
    try {
      for (let entry; (entry = directory.readSync());) {
        if (entry.isDirectory()) directories.push(join(path, entry.name));
        if (directories.length > 512) return null;
      }
    } finally {
      directory.closeSync();
    }
  }
  const ids = new Set();
  for (const directory of directories) {
    const found = idsIn(directory);
    if (found === null) return null;
    for (const id of found) ids.add(id.toLowerCase());
    if (ids.size > 1) return null;
  }
  return ids.size === 1 ? [...ids][0] : null;
}

try {
  const id = projectId(process.argv[1]);
  if (id !== null) process.stdout.write(id);
} catch {
  process.exitCode = 1;
}
