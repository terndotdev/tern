// What a person does with tern after installing it, in ten steps that are the same on macOS,
// Linux and Windows, with the same limits and messages (docs/ci.md, "The installed app
// scenario"). What a system does its own way is in macos.mjs, linux.mjs and windows.mjs.
//
// The app starts its server itself, with its own pipes, as it does for a person. The scenario
// then acts over the server's socket as a second client (client.mjs) and presses nothing in the
// window. No step is tried again: one that passes only at times is a defect.
import { spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";

import { Client, until } from "./client.mjs";
import { Processes } from "./processes.mjs";
import { FAKE_CLAUDE, TERMINAL_ANSWER } from "./profile.mjs";

/** Seconds, each many times what the slowest runner takes. */
const START = 120;
const PROVIDERS = 60;
const ANSWER = 60;
const TERMINAL = 30;
const STOP = 30;
/** The Claude adapter alone gives an agent 5 to end. */
const QUIT = 30;

const CLAUDE = { instanceId: "claudeAgent", model: "fake-model" };
const QUESTION = "Say this back";
const ATTACHMENT = Buffer.from("What the person attached.\n");
/** The server's setting the person changes, away from its default. */
const SETTING = { preventSleep: "off" };
/** The programs that have to run as the app quits, by what their command lines hold. */
const STARTED = {
  "tern-server": /tern-server/,
  "the Claude adapter": /bridge[\\/]bin\.mjs/,
  "the agent": /fake-claude\.mjs/,
  "the command in the terminal": /terminal\.mjs/,
};

/** One use of the app on `system`, from its installation to its removal. `packages` holds the
 * files `current`, which ships, and `older`, the same programs under a lower version. */
export class Scenario {
  constructor({ system, profile, packages, version, sdk, secret }) {
    Object.assign(this, { system, profile, packages, version, sdk, secret });
  }

  steps() {
    return [
      ["Install the package and start the app", () => this.#install()],
      ["Check Claude without its SDK and with it", () => this.#checkClaude()],
      ["Add a Git repository as a project", () => this.#addProject()],
      ["Start a conversation", () => this.#converse()],
      ["Start a conversation in a new worktree", () => this.#converseInWorktree()],
      ["Run a command in a terminal", () => this.#useTerminal()],
      ["Stop a turn that is under way", () => this.#stopTurn()],
      ["Quit the app", () => this.#quit()],
      ["Upgrade from an older package and find everything", () => this.#upgrade()],
      ["Uninstall and keep the person's data", () => this.#uninstall()],
    ];
  }

  // --- The steps -------------------------------------------------------------

  async #install() {
    await this.#installPackage(this.packages.current, this.version);
    this.#refuseTestFiles();
    await this.#start();
  }

  async #checkClaude() {
    await this.#claudeSays("that its SDK is not installed", ({ message }) =>
      message?.startsWith("The Claude Agent SDK is not installed."),
    );
    this.profile.installSdk(this.sdk);
    // The fake's own command reaches the row only from the fake, through the adapter and its SDK.
    await this.#claudeSays("the fake Claude Code's command", ({ slashCommands }) =>
      slashCommands?.some(({ name }) => name === "fake"),
    );
  }

  async #addProject() {
    this.profile.makeRepository();
    this.project = randomUUID();
    await this.client.call("projects.mutate", {
      type: "project.create",
      commandId: randomUUID(),
      projectId: this.project,
      title: "A project",
      workspaceRoot: this.profile.project,
    });
    await this.client.call("server.updateSettings", { patch: SETTING });
  }

  async #converse() {
    const attachment = await this.#attach();
    this.conversation = await this.#launch(QUESTION, { type: "root" }, [attachment]);
    await this.#answered(this.conversation, `echo: ${QUESTION}`);
  }

  async #converseInWorktree() {
    // Left out, the branch's name would be asked of a model, as the conversation's title would.
    const strategy = { type: "worktree", baseRef: "main", branch: "second" };
    this.second = await this.#launch("Say which folder you are in", strategy, []);
    const { text, thread } = await this.#answered(this.second, "folder: ");
    const folder = thread.worktreePath;
    if (!folder || !fs.existsSync(path.join(folder, "README.md"))) {
      throw new Error(`the conversation's worktree is not there: ${folder}`);
    }
    const real = fs.realpathSync.native;
    const listed = this.profile
      .git("worktree", "list", "--porcelain", "-z")
      .split("\0")
      .filter((line) => line.startsWith("worktree "))
      .map((line) => real(line.slice("worktree ".length)));
    if (listed.length !== 2 || !listed.includes(real(folder))) {
      throw new Error(`Git does not list the worktree ${folder}, only ${listed.join(", ")}`);
    }
    const ran = text.slice(text.indexOf("folder: ") + "folder: ".length).trim();
    if (real(ran) !== real(folder)) {
      throw new Error(`the agent ran in ${ran}, not in the worktree ${folder}`);
    }
  }

  async #useTerminal() {
    const terminal = { threadId: this.conversation, terminalId: "term-1" };
    let shown = "";
    const attach = { ...terminal, cwd: this.profile.project, cols: 200, rows: 40 };
    this.client.stream("terminal.attach", attach, (event) => {
      shown += event.data ?? event.snapshot?.history ?? "";
    });
    await until("the terminal's prompt", TERMINAL, () => shown !== "");
    await this.client.call("terminal.write", {
      ...terminal,
      data: `node "${this.profile.terminalProgram}"\r`,
    });
    await until("what the command in the terminal prints", TERMINAL, (saw) => {
      saw({ shown });
      return shown.includes(TERMINAL_ANSWER);
    });
  }

  async #stopTurn() {
    await this.#send(this.conversation, "Please never finish this");
    await this.#answered(this.conversation, "working on it", "running");
    await this.client.call("orchestration.dispatchCommand", {
      type: "thread.stop",
      commandId: randomUUID(),
      threadId: this.conversation,
    });
    await until("the turn to stop", STOP, async (saw) => {
      const { runs } = await this.client.thread(this.conversation);
      saw(runs.map(({ status }) => status));
      return runs.at(-1).status === "interrupted";
    });
  }

  async #quit() {
    const commands = this.processes.look().map(({ command }) => command);
    for (const [name, pattern] of Object.entries(STARTED)) {
      if (!commands.some((command) => pattern.test(command))) {
        throw new Error(`${name} does not run before the app quits: ${commands.join(" | ")}`);
      }
    }
    await this.#close();
  }

  async #upgrade() {
    const node = this.profile.chooseNode(this.system.node());
    await this.system.uninstall();
    await this.#installPackage(this.packages.older);
    await this.#installPackage(this.packages.current, this.version);
    await this.#start();
    await this.#answered(this.conversation, `echo: ${QUESTION}`, "interrupted");
    const { messages } = await this.client.thread(this.conversation);
    const attachmentId = messages.flatMap(({ attachments = [] }) => attachments)[0]?.id;
    if (attachmentId === undefined) throw new Error("the conversation lost its attachment");
    const { relativeUrl } = await this.client.call("assets.createUrl", {
      resource: { _tag: "attachment", attachmentId, disposition: "inline" },
    });
    if (!(await this.client.fetch(relativeUrl)).equals(ATTACHMENT)) {
      throw new Error("the attachment does not hold what it did before the upgrade");
    }
    const { preventSleep } = await this.client.call("server.getSettings", {});
    if (preventSleep !== SETTING.preventSleep) {
      throw new Error(`the server's setting is ${preventSleep}, not ${SETTING.preventSleep}`);
    }
    // The app hands its server the Node its own settings name.
    await until("the Claude adapter to run on the Node of the app's settings", PROVIDERS, (saw) => {
      const adapters = this.processes
        .look()
        .map(({ command }) => command)
        .filter((command) => STARTED["the Claude adapter"].test(command));
      saw(adapters);
      return adapters.some((command) => command.includes(node));
    });
    await this.#close();
  }

  async #uninstall() {
    const folders = [...new Set([this.profile.data, this.profile.config])];
    const before = digests(folders);
    await this.system.uninstall();
    const left = present(this.system);
    if (left.length > 0) throw new Error(`uninstalling left ${left.join(", ")}`);
    const after = digests(folders);
    const changed = [...before].filter(([file, digest]) => after.get(file) !== digest);
    if (before.size === 0 || changed.length > 0) {
      const files = changed.map(([file]) => file).join(", ") || "none was there";
      throw new Error(`uninstalling changed or removed the person's files: ${files}`);
    }
  }

  // --- The app ---------------------------------------------------------------

  async #installPackage(file, version) {
    await this.system.install(file);
    const installed = this.system.version();
    if (version === undefined ? installed === this.version : installed !== version) {
      const expected = version ?? `one below ${this.version}`;
      throw new Error(`${path.basename(file)} installed version ${installed}, not ${expected}`);
    }
  }

  /** The package holds neither what stands in for an agent nor the SDK, which tern does not
   * redistribute. */
  #refuseTestFiles() {
    const fake = digest(FAKE_CLAUDE);
    const refused = this.system
      .installed()
      .flatMap(filesUnder)
      .filter((file) => {
        const test = /fake[-_.]?(bridge|claude|agent)|claude-agent-sdk/i.test(file);
        return test || digest(file) === fake;
      });
    if (refused.length > 0) throw new Error(`the package ships ${refused.join(", ")}`);
  }

  /** Starts the app, and connects once its own server listens and its window is drawn. */
  async #start() {
    const { profile, system } = this;
    const logged = fs.existsSync(profile.log) ? fs.statSync(profile.log).size : 0;
    const output = path.join(profile.scratch, "tern.log");
    const drawn = fs.existsSync(output) ? fs.statSync(output).size : 0;
    const written = fs.openSync(output, "a");
    const [program, ...args] = system.command();
    const app = spawn(program, args, {
      cwd: profile.home,
      env: profile.env,
      stdio: ["ignore", written, written],
    });
    fs.closeSync(written);
    let ended;
    app.on("error", ({ message }) => (ended = `did not start: ${message}`));
    app.on("exit", (code, signal) => (ended ??= `ended with ${code ?? signal}`));
    this.app = { pid: app.pid, ended: () => ended };
    this.processes = new Processes(system, this.app, [profile.scratch, ...system.installed()]);
    const runs = () => {
      if (ended !== undefined) throw new Error(`the app ${ended}`);
    };
    const address = await until("the app's server to listen", START, (saw) => {
      runs();
      const said = since(profile.log, logged);
      saw(said.slice(-1_000) || "no log of the server");
      return /tern-server listening on http:\/\/(127\.0\.0\.1:\d+)/.exec(said)?.[1];
    });
    await until("the app to draw its window", START, () => {
      runs();
      return since(output, drawn).includes(" first frame");
    });
    const started = this.processes.look().filter(({ parent }) => parent === app.pid);
    if (!started.some(({ command }) => STARTED["tern-server"].test(command))) {
      const commands = started.map(({ command }) => command).join(" | ") || "nothing";
      throw new Error(`the app did not start the server itself, but ${commands}`);
    }
    this.client = await Client.pair({
      address,
      server: system.server(),
      base: profile.base,
      env: profile.env,
      secret: this.secret,
    });
  }

  /** Quits the app as a person does, and waits until nothing it started is left. */
  async #close() {
    this.client.close();
    await this.system.quit(this.app.pid);
    const ended = await until("the app to end", QUIT, () => this.app.ended());
    if (ended !== "ended with 0") throw new Error("the app did not quit as it should");
    await until("everything the app started to end", QUIT, (saw) => {
      const left = this.processes.left();
      saw(left.map(({ command }) => command));
      return left.length === 0;
    });
  }

  // --- What the person does --------------------------------------------------

  async #claudeSays(what, met) {
    await until(`Claude's row to say ${what}`, PROVIDERS, async (saw) => {
      const { providers } = await this.client.call("server.refreshProviders", {});
      const claude = providers.find(({ driver }) => driver === "claudeAgent");
      saw(claude ?? "no row for Claude");
      return claude !== undefined && met(claude);
    });
  }

  async #attach() {
    const file = { name: "notes.txt", mimeType: "text/plain", sizeBytes: ATTACHMENT.length };
    const { attachmentId, relativeUrl } = await this.client.call("attachments.createUploadUrl", {
      type: "file",
      ...file,
    });
    await this.client.fetch(relativeUrl, { method: "POST", body: ATTACHMENT });
    return { type: "file", id: attachmentId, ...file };
  }

  async #launch(text, workspaceStrategy, attachments) {
    const threadId = randomUUID();
    await this.client.call("orchestration.launchThread", {
      commandId: randomUUID(),
      creationSource: "web",
      threadId,
      projectId: this.project,
      title: text,
      generateTitle: false,
      modelSelection: CLAUDE,
      runtimeMode: "full-access",
      interactionMode: "default",
      workspaceStrategy,
      initialMessage: { messageId: randomUUID(), text, attachments },
    });
    return threadId;
  }

  async #send(threadId, text) {
    await this.client.call("orchestration.dispatchCommand", {
      type: "message.dispatch",
      commandId: randomUUID(),
      threadId,
      messageId: randomUUID(),
      text,
      attachments: [],
      createdBy: "user",
      creationSource: "web",
      dispatchMode: { type: "start_immediately" },
      deliveryIntent: "auto",
    });
  }

  /** Waits until the agent's answer starts with `start` and the latest turn is `status`. */
  async #answered(threadId, start, status = "completed") {
    return until(`the agent's answer "${start}…" in a ${status} turn`, ANSWER, async (saw) => {
      const { thread, runs, turnItems } = await this.client.thread(threadId);
      const answers = turnItems
        .filter(({ type }) => type === "assistant_message")
        .map(({ text }) => text);
      saw({ turns: runs.map((run) => run.status), answers });
      const text = answers.find((answer) => answer.startsWith(start));
      return text !== undefined && runs.at(-1)?.status === status && { text, thread };
    });
  }
}

// --- Files --------------------------------------------------------------------

/** What of tern is installed on `system`, a link that leads nowhere too. */
export function present(system) {
  return system
    .installed()
    .filter((file) => fs.lstatSync(file, { throwIfNoEntry: false }) !== undefined);
}

function since(file, offset) {
  return fs.existsSync(file) ? fs.readFileSync(file).subarray(offset).toString("utf8") : "";
}

function filesUnder(folder) {
  if (!fs.existsSync(folder)) return [];
  if (!fs.statSync(folder).isDirectory()) return [folder];
  return fs
    .readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => path.join(entry.parentPath, entry.name));
}

function digest(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

/** The digest of every file under the folders, by its path. */
function digests(folders) {
  return new Map(folders.flatMap(filesUnder).map((file) => [file, digest(file)]));
}
