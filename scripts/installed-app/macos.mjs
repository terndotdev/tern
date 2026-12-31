// How a Mac installs, runs and removes tern: from the disk image into Applications.
import * as fs from "node:fs";
import * as path from "node:path";

import { answer } from "./answer.mjs";

export { addClaude, processes } from "./unix.mjs";

const APP = "/Applications/tern.app";
const PROGRAMS = `${APP}/Contents/MacOS`;

export const name = "macOS";
export const keeps = ["LANG", "LOGNAME", "USER"];

/** Drags tern onto Applications in the opened image, over the one there. */
export function install(image) {
  // On the startup disk: macOS mounts no image on a folder of some others.
  const opened = fs.mkdtempSync("/tmp/tern-check-image-");
  const options = ["-readonly", "-nobrowse", "-noautoopen", "-mountpoint", opened];
  try {
    answer("/usr/bin/hdiutil", ["attach", image, ...options]);
    try {
      fs.rmSync(APP, { recursive: true, force: true });
      answer("/usr/bin/ditto", [`${opened}/tern.app`, APP]);
    } finally {
      answer("/usr/bin/hdiutil", ["detach", opened, "-force"]);
    }
  } finally {
    fs.rmdirSync(opened);
  }
}

export function uninstall() {
  fs.rmSync(APP, { recursive: true });
}

export function installed() {
  return [APP];
}

export function version() {
  const asked = ["-c", "Print :CFBundleShortVersionString", `${APP}/Contents/Info.plist`];
  return answer("/usr/libexec/PlistBuddy", asked).trim();
}

export function command() {
  return [`${PROGRAMS}/tern`];
}

export function server() {
  return `${PROGRAMS}/tern-server`;
}

/** Asks the app to quit as the Dock's menu does. */
export function quit(pid) {
  const app = `$.NSRunningApplication.runningApplicationWithProcessIdentifier(${pid})`;
  const ask = `ObjC.import("AppKit"); String(${app}.terminate)`;
  const asked = answer("/usr/bin/osascript", ["-l", "JavaScript", "-e", ask]).trim();
  if (asked !== "true") throw new Error(`macOS did not ask the app to quit: ${asked}`);
}

/** The Node the person has: the one this check runs on. */
export function node() {
  return process.execPath;
}

/** Where that Node is, and the system's own programs. */
export function programs() {
  return [path.dirname(node()), "/usr/bin", "/bin"];
}

export function folders(home) {
  const folder = path.join(home, "Library", "Application Support", "tern");
  return { data: folder, config: folder };
}
