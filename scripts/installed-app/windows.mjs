// How Windows installs, runs and removes tern: with its installer, for the person alone.
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

import { answer } from "./answer.mjs";
import { until } from "./client.mjs";

const { APPDATA = "", LOCALAPPDATA = "", SystemRoot = "C:\\Windows" } = process.env;
const FOLDER = path.win32.join(LOCALAPPDATA, "Programs", "tern");
const SHORTCUT = path.win32.join(
  ...[APPDATA, "Microsoft", "Windows", "Start Menu", "Programs", "tern.lnk"],
);
const UNINSTALL =
  "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\dev.tern.tern_is1";
const SYSTEM = path.win32.join(SystemRoot, "System32");
const POWERSHELL = path.win32.join(SYSTEM, "WindowsPowerShell", "v1.0");
const SILENT = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"];
/** The uninstaller's own copy removes the last files after the one that was started ended. */
const REMOVAL = 30;

export const name = "Windows";
/** Programs do not start without some of these, and look up the others. */
export const keeps = [
  ...["ComSpec", "NUMBER_OF_PROCESSORS", "OS", "PATHEXT", "PROCESSOR_ARCHITECTURE"],
  ...["ProgramData", "ProgramFiles", "SystemDrive", "SystemRoot", "USERNAME", "windir"],
];

/** Runs Setup or its uninstaller, which say why they stopped only in a log. */
function setup(program, ...options) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "tern-check-setup-"));
  const log = path.join(folder, "setup.log");
  try {
    answer(program, [...SILENT, ...options, `/LOG=${log}`]);
  } catch (error) {
    const said = fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim() : "no log";
    throw new Error(`${error.message}. Its log ends with: ${said.slice(-1_500)}`);
  } finally {
    fs.rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

export function install(installer) {
  setup(installer, "/SP-");
}

export async function uninstall() {
  const uninstaller = fs.readdirSync(FOLDER).find((file) => /^unins\d{3}\.exe$/.test(file));
  if (uninstaller === undefined) throw new Error(`there is no uninstaller in ${FOLDER}`);
  setup(path.join(FOLDER, uninstaller));
  await until("the uninstaller to remove tern", REMOVAL, () => !installed().some(fs.existsSync));
}

export function installed() {
  return [FOLDER, SHORTCUT];
}

export function version() {
  const asked = ["query", UNINSTALL, "/v", "DisplayVersion", "/reg:64"];
  const [, found] = /DisplayVersion\s+REG_SZ\s+(\S+)/.exec(answer("reg", asked)) ?? [];
  return found;
}

/** What the shortcut in the Start menu runs. */
export function command() {
  return [path.join(FOLDER, "tern.exe")];
}

export function server() {
  return path.join(FOLDER, "tern-server.exe");
}

/** Closes the app's window: without /F it is asked to, not ended. */
export function quit(pid) {
  answer("taskkill", ["/PID", String(pid)]);
}

export function processes() {
  const script = [
    "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)",
    "Get-CimInstance Win32_Process | Where-Object CreationDate | ForEach-Object {",
    "  $command = if ($_.CommandLine) { $_.CommandLine } else { $_.Name }",
    "  $started = ([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds()",
    "  @{pid = $_.ProcessId; parent = $_.ParentProcessId; started = $started; command = $command}",
    "} | ConvertTo-Json -Compress",
  ].join("\n");
  const run = ["-NoProfile", "-NonInteractive", "-Command", script];
  return JSON.parse(answer(path.join(POWERSHELL, "powershell.exe"), run));
}

/** Compiles a `claude.exe` that runs the fake beside it: the Claude Agent SDK starts no script. */
export function addClaude(folder) {
  const source = fileURLToPath(new URL("claude.rs", import.meta.url));
  // In the repository, which pins the toolchain.
  const options = { cwd: path.dirname(source) };
  answer("rustc", ["--edition=2024", source, "-o", path.join(folder, "claude.exe")], options);
}

/** The Node the person has: the one this check runs on. */
export function node() {
  return process.execPath;
}

/** Where that Node and Git are, and the system's own programs. */
export function programs() {
  const git = (process.env.PATH ?? "")
    .split(path.delimiter)
    .find((folder) => fs.existsSync(path.join(folder, "git.exe")));
  if (git === undefined) throw new Error("Git is not on PATH");
  return [path.dirname(node()), git, SYSTEM, SystemRoot, POWERSHELL];
}

export function folders(_home, env) {
  const folder = path.join(env.LOCALAPPDATA, "tern");
  return { data: folder, config: folder };
}
