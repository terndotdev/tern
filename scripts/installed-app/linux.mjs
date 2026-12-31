// How Ubuntu and Arch Linux install, run and remove tern: with their package manager, which asks
// for sudo.
import * as fs from "node:fs";
import * as path from "node:path";

import { answer } from "./answer.mjs";

export { addClaude, processes } from "./unix.mjs";

const PACKAGE = "tern-desktop";
const APP_ID = "io.github.terndotdev.tern";
const FOLDER = "/usr/lib/tern-desktop";
const PACMAN = fs.existsSync("/usr/bin/pacman");
const APT = ["env", "DEBIAN_FRONTEND=noninteractive", "apt-get"];

/** With its distribution, since the packages are used on more than one. */
export const name = `Linux (${distribution()})`;
/** The display and the bus, beside who the person is. */
export const keeps = [
  ...["LANG", "LOGNAME", "USER"],
  ...["DBUS_SESSION_BUS_ADDRESS", "DISPLAY", "XAUTHORITY"],
];

function distribution() {
  const file = "/etc/os-release";
  const text = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  return /^PRETTY_NAME="?([^"\n]*)/m.exec(text)?.[1] ?? "unknown";
}

const asRoot = (...command) => answer("sudo", ["-n", ...command]);

export function install(file) {
  if (PACMAN) asRoot("pacman", "-U", "--noconfirm", file);
  else asRoot(...APT, "install", "-yq", file);
}

export function uninstall() {
  if (PACMAN) asRoot("pacman", "-R", "--noconfirm", PACKAGE);
  else asRoot(...APT, "remove", "-yq", PACKAGE);
}

export function installed() {
  return [
    FOLDER,
    "/usr/bin/tern-desktop",
    `/usr/share/applications/${APP_ID}.desktop`,
    `/usr/share/icons/hicolor/scalable/apps/${APP_ID}.svg`,
  ];
}

export function version() {
  if (!PACMAN) return answer("dpkg-query", ["-W", "-f=${Version}", PACKAGE]);
  // What ships is the first release of its version.
  return answer("pacman", ["-Q", PACKAGE]).trim().split(" ")[1].replace(/-1$/, "");
}

/** What the desktop entry runs. */
export function command() {
  return ["tern-desktop"];
}

export function server() {
  return `${FOLDER}/tern-server`;
}

/** Presses the shortcut that closes the window, which the window manager handles. */
export function quit(pid) {
  const named = `^${APP_ID.replaceAll(".", "\\.")}$`;
  const own = ["--onlyvisible", "--pid", String(pid), "--class", named];
  const [window] = answer("xdotool", ["search", "--all", "--limit", "1", ...own]).split("\n");
  answer("xdotool", ["windowactivate", "--sync", window]);
  answer("xdotool", ["key", "alt+F4"]);
}

/** The Node the package depends on. */
export function node() {
  return "/usr/bin/node";
}

/** Where that Node and the system's own programs are. */
export function programs() {
  return ["/usr/bin", "/bin"];
}

export function folders(home) {
  return {
    data: path.join(home, ".local", "share", "tern"),
    config: path.join(home, ".config", "tern"),
  };
}
