// The scratch profile the installed app runs on: a home folder with a space and Hangul in its
// name, a Claude Code that reaches no model, and an environment made here, with nothing of the
// person's own in it (docs/ci.md, "The installed app scenario").
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const WINDOWS = process.platform === "win32";
export const FAKE_CLAUDE = fileURLToPath(
  new URL("../../bridge/test/fixtures/fake-claude.mjs", import.meta.url),
);
/** The files a login shell reads, from which tern-server takes its PATH outside Windows. */
const SHELL_PROFILES = [".zshenv", ".zprofile", ".zshrc", ".profile", ".bash_profile", ".bashrc"];
const SDK = "@anthropic-ai/claude-agent-sdk";
/** Nothing listens there, so nothing is fetched. */
const NOWHERE = "http://127.0.0.1:9";
/** What the command in the terminal prints. The command itself does not hold the answer, which the
 * terminal shows too, as it is typed. */
export const TERMINAL_ANSWER = "the terminal says 42";
const TERMINAL_PROGRAM =
  "console.log(`the terminal says ${6 * 7}`);\nsetInterval(() => {}, 1_000);\n";

export class Profile {
  constructor() {
    // As the system names it, not through a link or a short name of Windows'.
    const made = fs.mkdtempSync(path.join(os.tmpdir(), "tern-check-"));
    this.scratch = fs.realpathSync.native(made);
    this.home = this.folder("김 조");
    this.programs = this.folder("bin");
    this.temporary = this.folder("tmp");
    this.project = path.join(this.home, "a project");
    this.terminalProgram = path.join(this.programs, "terminal.mjs");
  }

  /** Adds the programs of `system`, and the environment the app starts with. */
  fill(system) {
    fs.writeFileSync(this.terminalProgram, TERMINAL_PROGRAM);
    fs.copyFileSync(FAKE_CLAUDE, path.join(this.programs, "fake-claude.mjs"));
    system.addClaude(this.programs);
    this.env = this.#environment(system);
    ({ data: this.data, config: this.config } = system.folders(this.home, this.env));
    /** The folder tern-server serves, and its log. */
    this.base = path.join(this.data, "server");
    this.log = path.join(this.data, "tern-server.log");
  }

  folder(...parts) {
    const made = path.join(this.scratch, ...parts);
    fs.mkdirSync(made, { recursive: true, mode: 0o700 });
    return made;
  }

  #environment(system) {
    const PATH = [this.programs, ...system.programs()].join(path.delimiter);
    const env = {
      ...Object.fromEntries(
        system.keeps.filter((name) => name in process.env).map((name) => [name, process.env[name]]),
      ),
      PATH,
      HOME: this.home,
      TERN_KEYCHAIN: "off",
      TERN_NOTIFICATIONS: "off",
      // Has tern say when it drew its window (crates/app/src/perf.rs).
      TERN_FRAME_LOG: "1",
      TMPDIR: this.temporary,
      XDG_CONFIG_HOME: path.join(this.home, ".config"),
      XDG_DATA_HOME: path.join(this.home, ".local", "share"),
      XDG_CACHE_HOME: path.join(this.home, ".cache"),
      XDG_STATE_HOME: path.join(this.home, ".local", "state"),
      XDG_RUNTIME_DIR: this.folder("run"),
      HTTP_PROXY: NOWHERE,
      HTTPS_PROXY: NOWHERE,
      ALL_PROXY: NOWHERE,
      NO_PROXY: "127.0.0.1,localhost",
    };
    if (WINDOWS) {
      return {
        ...env,
        USERPROFILE: this.home,
        LOCALAPPDATA: this.folder("김 조", "AppData", "Local"),
        APPDATA: this.folder("김 조", "AppData", "Roaming"),
        TEMP: this.temporary,
        TMP: this.temporary,
      };
    }
    for (const name of SHELL_PROFILES) {
      fs.writeFileSync(path.join(this.home, name), `export PATH="${PATH}"\n`);
    }
    return { ...env, SHELL: fs.existsSync("/bin/zsh") ? "/bin/zsh" : "/bin/bash" };
  }

  /** Runs Git in the project, as the person who made it. */
  git(...args) {
    const identity = ["-c", "user.name=tern check", "-c", "user.email=check@example.invalid"];
    const ran = spawnSync("git", [...identity, ...args], {
      cwd: this.project,
      env: this.env,
      encoding: "utf8",
      timeout: 60_000,
      windowsHide: true,
    });
    if (ran.status !== 0) {
      throw new Error(`git ${args[0]} failed: ${ran.error?.message ?? ran.stderr}`);
    }
    return ran.stdout;
  }

  /** Makes the project's folder, a Git repository with one commit on `main`. */
  makeRepository() {
    fs.mkdirSync(this.project, { recursive: true });
    fs.writeFileSync(path.join(this.project, "README.md"), "# A project\n");
    this.git("init", "--quiet", "--initial-branch=main");
    this.git("add", "README.md");
    this.git("commit", "--quiet", "--message", "Start");
  }

  /** Chooses another path for `node` in the app's settings, as the person does under Settings,
   * Local server, and returns it. The app must not run meanwhile. */
  chooseNode(node) {
    const chosen = path.join(this.folder("chosen"), path.basename(node));
    // A link needs rights on Windows that a person may not have.
    if (WINDOWS) fs.copyFileSync(node, chosen);
    else fs.symlinkSync(node, chosen);
    const file = path.join(this.config, "settings.json");
    const settings = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
    fs.mkdirSync(this.config, { recursive: true });
    fs.writeFileSync(file, `${JSON.stringify({ ...settings, nodePath: chosen })}\n`);
    return chosen;
  }

  /** Puts the Claude Agent SDK in `folder`, which tern does not ship, where tern-server installs
   * it. A release build takes it from npm alone, so the install itself is tested elsewhere
   * (crates/server/tests/it/claude_pipe.rs). */
  installSdk(folder) {
    const { name, version } = JSON.parse(
      fs.readFileSync(path.join(folder, "package.json"), "utf8"),
    );
    if (name !== SDK) throw new Error(`${folder} is not the package folder of ${SDK}`);
    const installed = path.join(this.base, "tools", "claude-agent-sdk", version);
    fs.cpSync(folder, installed, { recursive: true });
  }

  remove() {
    fs.rmSync(this.scratch, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
  }
}
