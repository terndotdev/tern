// Records the repository identities upstream's own `RepositoryIdentityResolver` gives scratch
// repositories, for `tests/it/identity.rs`.
//
// Each case is a list of steps that build a folder: git commands, files, folders and symlinks.
// The recorder builds every case under `<scratch>/cases`, resolves the case's folder with
// `RepositoryIdentityResolver.make()` and its default `refine`, which leaves the identity as
// resolved, and encodes the result with the `RepositoryIdentity` schema, as the wire sends it.
// It also records what Cursor Origin's `refineRepositoryIdentity`, the one refine that reads
// nothing outside the identity, makes of it. The output keeps each case's steps, so the Rust
// test rebuilds the same folders, with `<root>` in place of the cases folder.
//
// Nothing here reads the developer's configuration: every git and ssh child runs with HOME,
// XDG_CONFIG_HOME and GIT_CONFIG_GLOBAL in the scratch folder and GIT_CONFIG_NOSYSTEM set, and
// `ssh` is a fake first on PATH that prints canned `ssh -G` output for the hosts a case names.
//
// Run it with Node 26 against an upstream checkout at `UPSTREAM_REF` with its packages installed:
//
//   node crates/server-projection/tests/fixtures/record-repository-identities.ts \
//     <checkout> <scratch> crates/server-projection/tests/fixtures/repository-identities.json

import { execFileSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const [checkout, scratchArg, out] = process.argv.slice(2);
if (!checkout || !scratchArg || !out) {
  console.error("usage: record-repository-identities.ts <checkout> <scratch> <out>");
  process.exit(2);
}

type Step =
  | { readonly git: ReadonlyArray<string> }
  | { readonly write: readonly [string, string] }
  | { readonly mkdir: string }
  | { readonly symlink: readonly [string, string] };

interface Case {
  readonly name: string;
  readonly steps: ReadonlyArray<Step>;
  /** The folder to resolve, below the case's folder. */
  readonly cwd?: string;
  /** Canned `ssh -G` output, by the argument ssh is given (`user@host`). */
  readonly ssh?: Readonly<Record<string, string>>;
  /** Why Rust answers Unsure: a refine that reads settings, CLI logins or the network runs. */
  readonly unsure?: string;
}

const git = (...args: ReadonlyArray<string>): Step => ({ git: args });
const repo = (...remotes: ReadonlyArray<readonly [string, string]>): ReadonlyArray<Step> => [
  git("init", "-q", "repo"),
  ...remotes.map(([name, url]) => git("-C", "repo", "remote", "add", name, url)),
];
const config = (key: string, value: string) => git("-C", "repo", "config", key, value);
const origin = (url: string) => repo(["origin", url]);

const GITHUB_REFINE = "GitHub's refine asks gh whether an unknown host is GitHub Enterprise";
const FORGEJO_REFINE = "Forgejo's refine asks the signed-in login for the web URL";
const NON_ASCII = "Rust reads only ASCII remotes, where JavaScript string rules are plain";

const cases: ReadonlyArray<Case> = [
  { name: "github-https", steps: origin("https://github.com/T3Tools/t3code.git") },
  { name: "github-scp", steps: origin("git@github.com:T3Tools/t3code.git") },
  { name: "github-ssh-url", steps: origin("ssh://git@github.com/T3Tools/t3code.git") },
  { name: "github-ssh-port", steps: origin("ssh://git@github.com:2222/T3Tools/t3code.git") },
  { name: "github-userless-scp", steps: origin("github.com:T3Tools/t3code.git") },
  {
    name: "github-credentials",
    steps: origin("https://me:secret@github.com/me/t3code.git?token=abc"),
  },
  {
    name: "github-enterprise-port",
    steps: origin("https://github.example.com:8443/Team/App.git"),
  },
  { name: "github-ghe-com", steps: origin("git@acme.ghe.com:team/app.git") },
  { name: "github-uppercase", steps: origin("HTTPS://GitHub.COM/Owner/Repo.GIT/") },
  { name: "github-trailing-slash", steps: origin("https://github.com/owner/repo/") },
  { name: "github-escaped", steps: origin("https://github.com/Owner/A%20(B).git") },
  { name: "github-space", steps: origin("https://github.com/owner/my repo.git") },
  { name: "gitlab-subgroups", steps: origin("https://gitlab.com/group/sub/project.git") },
  {
    name: "gitlab-altssh",
    steps: origin("ssh://git@altssh.gitlab.com:443/group/sub/project.git"),
  },
  { name: "gitlab-self-hosted", steps: origin("git@gitlab.corp.example:team/app.git") },
  { name: "bitbucket-https", steps: origin("https://user@bitbucket.org/team/repo.git") },
  { name: "bitbucket-scp", steps: origin("git@bitbucket.org:team/repo.git") },
  {
    name: "bitbucket-altssh",
    steps: origin("ssh://git@altssh.bitbucket.org:443/team/repo.git"),
  },
  {
    name: "azure-https",
    steps: origin("https://Acme@dev.azure.com/Acme/Platform/_git/Tool.git"),
  },
  { name: "azure-ssh", steps: origin("git@ssh.dev.azure.com:v3/Acme/Platform/Tool") },
  {
    name: "azure-visualstudio",
    steps: origin("https://acme.visualstudio.com/DefaultCollection/Platform/_git/Tool"),
  },
  { name: "azure-vs-ssh", steps: origin("acme@vs-ssh.visualstudio.com:v3/acme/Platform/Tool") },
  {
    name: "codeberg-https",
    steps: origin("https://codeberg.org/forgejo/forgejo.git"),
    unsure: FORGEJO_REFINE,
  },
  // `parseForgejoRemote` reads neither a `git:` URL nor an SCP path, so no refine runs.
  { name: "codeberg-git-scheme", steps: origin("git://codeberg.org/owner/repo.git") },
  {
    name: "gitea-self-hosted",
    steps: origin("git@gitea.example.com:team/app.git"),
    unsure: FORGEJO_REFINE,
  },
  { name: "cursor-origin-https", steps: origin("https://origin.cursor.com/acme/app.git") },
  { name: "cursor-origin-scp", steps: origin("git@origin.cursor.com:acme/app.git") },
  { name: "gitcafe", steps: origin("https://git.cafe/owner/repo.git") },
  { name: "gitcafe-staging", steps: origin("git@staging.git.cafe:owner/repo.git") },
  { name: "tanstack", steps: origin("https://source.tanstack.com/@tanstack/router.git") },
  { name: "tanstack-scp", steps: origin("git@source.tanstack.com:@tanstack/router.git") },
  {
    name: "unknown-host",
    steps: origin("https://git.example.com/team/repo.git"),
    unsure: GITHUB_REFINE,
  },
  {
    name: "ipv6-host",
    steps: origin("ssh://git@[::1]/team/repo.git"),
    unsure: GITHUB_REFINE,
  },
  {
    name: "fork",
    steps: repo(
      ["upstream", "https://github.com/T3Tools/t3code.git"],
      ["origin", "git@github.com:me/t3code.git"],
    ),
  },
  {
    name: "fork-same-repository",
    steps: repo(
      ["upstream", "https://github.com/T3Tools/t3code.git"],
      ["origin", "git@github.com:t3tools/T3Code.git"],
    ),
  },
  {
    name: "gh-resolved-base",
    steps: [
      ...repo(
        ["upstream", "https://github.com/T3Tools/t3code.git"],
        ["origin", "git@github.com:me/t3code.git"],
      ),
      config("remote.origin.gh-resolved", "base"),
    ],
  },
  {
    name: "gh-resolved-owner-repo",
    steps: [
      ...repo(
        ["origin", "git@github.com:me/t3code.git"],
        ["parent", "https://github.com/T3Tools/t3code.git"],
      ),
      config("remote.origin.gh-resolved", "t3tools/T3Code"),
    ],
  },
  {
    name: "gh-resolved-two-marks",
    steps: [
      ...repo(
        ["origin", "git@github.com:me/t3code.git"],
        ["upstream", "https://github.com/T3Tools/t3code.git"],
      ),
      config("remote.origin.gh-resolved", "base"),
      config("remote.upstream.gh-resolved", "base"),
    ],
  },
  {
    name: "gh-resolved-unfetched-repository",
    steps: [
      ...repo(
        ["origin", "git@github.com:me/t3code.git"],
        ["upstream", "https://github.com/T3Tools/t3code.git"],
      ),
      config("remote.origin.gh-resolved", "Other/repo"),
    ],
  },
  {
    name: "gh-resolved-other-host",
    steps: [
      ...repo(
        ["origin", "https://gitlab.com/me/t3code.git"],
        ["mirror", "https://github.com/T3Tools/t3code.git"],
      ),
      config("remote.origin.gh-resolved", "T3Tools/t3code"),
    ],
  },
  {
    name: "insteadof-proxy",
    steps: [
      ...origin("https://github.com/T3Tools/t3code.git"),
      config("url.https://proxy.example/.insteadOf", "https://github.com/"),
    ],
  },
  {
    name: "insteadof-shorthand",
    steps: [
      ...origin("gh:T3Tools/t3code"),
      config("url.https://github.com/.insteadOf", "gh:"),
    ],
  },
  {
    name: "local-remotes-ignored",
    steps: repo(
      ["gb-local", "."],
      ["local", "../other"],
      ["file", "file:///srv/git/repo.git"],
      ["drive", "c:/repos/x"],
      ["zeta", "https://github.com/a/b.git"],
    ),
  },
  {
    name: "only-local-remotes",
    steps: repo(["gb-local", "."], ["file", "file:///srv/git/repo.git"]),
  },
  {
    name: "sorted-fallback",
    steps: repo(
      ["mirror", "https://gitlab.com/m/r.git"],
      ["Backup", "https://github.com/b/r.git"],
      ["_old", "https://bitbucket.org/o/r.git"],
      ["a-b", "https://github.com/ab/r.git"],
    ),
  },
  {
    name: "sorted-fallback-case",
    steps: repo(
      ["Mirror", "https://github.com/upper/r.git"],
      ["mirror", "https://github.com/lower/r.git"],
    ),
  },
  { name: "no-remotes", steps: [git("init", "-q", "repo")] },
  { name: "not-a-repo", steps: [{ mkdir: "repo" }] },
  { name: "missing-folder", steps: [{ mkdir: "repo" }], cwd: "missing" },
  { name: "a-file", steps: [{ write: ["repo", "not a folder\n"] }] },
  {
    name: "bare",
    steps: [
      git("init", "-q", "--bare", "repo.git"),
      git("-C", "repo.git", "remote", "add", "origin", "git@github.com:T3Tools/t3code.git"),
    ],
    cwd: "repo.git",
  },
  {
    name: "dot-bare",
    steps: [
      { mkdir: "repo" },
      git("init", "-q", "--bare", "repo/.git"),
      git("--git-dir=repo/.git", "remote", "add", "origin", "https://github.com/T3Tools/t3code.git"),
    ],
  },
  {
    name: "checkout-git-folder",
    steps: origin("https://github.com/T3Tools/t3code.git"),
    cwd: "repo/.git",
  },
  {
    name: "linked-worktree",
    steps: [
      ...origin("https://github.com/T3Tools/t3code.git"),
      git("-C", "repo", "worktree", "add", "-q", "--orphan", "-b", "side", "../wt"),
    ],
    cwd: "wt",
  },
  {
    name: "gitfile",
    steps: [
      ...origin("https://gitlab.com/group/app.git"),
      { mkdir: "other" },
      { write: ["other/.git", "gitdir: ../repo/.git\n"] },
    ],
    cwd: "other",
  },
  {
    name: "nested-cwd",
    steps: [...origin("https://github.com/T3Tools/t3code.git"), { mkdir: "repo/sub/dir" }],
    cwd: "repo/sub/dir",
  },
  {
    name: "symlinked-cwd",
    steps: [...origin("https://github.com/T3Tools/t3code.git"), { symlink: ["repo", "link"] }],
    cwd: "link",
  },
  {
    name: "ssh-alias",
    steps: origin("git@github.com-personal:owner/repo.git"),
    ssh: { "git@github.com-personal": "user git\nhostname github.com\nport 22\n" },
  },
  {
    name: "ssh-alias-dotless",
    steps: origin("git@work:team/app.git"),
    ssh: { "git@work": "hostname gitlab.com\nport 22\n" },
    unsure: GITHUB_REFINE,
  },
  {
    name: "ssh-alias-userless",
    steps: origin("personal:owner/repo.git"),
    ssh: { personal: "hostname github.com\n" },
    unsure: GITHUB_REFINE,
  },
  {
    name: "ssh-alias-ip",
    steps: origin("git@github.com-ip:team/app.git"),
    ssh: { "git@github.com-ip": "hostname 192.168.0.10\n" },
  },
  {
    name: "ssh-alias-private-dotted",
    steps: origin("git@github.com-work:team/app.git"),
    ssh: { "git@github.com-work": "hostname github.corp.example\n" },
  },
  {
    name: "ssh-alias-uppercase-hostname",
    steps: origin("ssh://git@gitlab.com-me/team/app.git"),
    ssh: { "git@gitlab.com-me": "user git\nhostname  GitLab.COM \n" },
  },
  {
    name: "ssh-alias-fails",
    steps: origin("git@github.com-none:owner/repo.git"),
  },
  {
    name: "ssh-alias-fork",
    steps: repo(
      ["upstream", "git@github.com-personal:T3Tools/t3code.git"],
      ["origin", "git@github.com-fork:me/t3code.git"],
    ),
    ssh: {
      "git@github.com-personal": "hostname github.com\n",
      "git@github.com-fork": "hostname github.com\n",
    },
  },
  {
    name: "ssh-alias-same-key",
    steps: repo(
      ["upstream", "git@github.com:T3Tools/t3code.git"],
      ["origin", "git@github.com-alias:T3Tools/t3code.git"],
    ),
    ssh: { "git@github.com-alias": "hostname github.com\n" },
  },
  {
    name: "partial-clone",
    steps: [
      ...origin("git@github.com:T3Tools/t3code.git"),
      config("remote.origin.promisor", "true"),
      config("remote.origin.partialclonefilter", "blob:none"),
    ],
  },
  {
    name: "push-url",
    steps: [
      ...origin("git@github.com:T3Tools/t3code.git"),
      git("-C", "repo", "remote", "set-url", "--push", "origin", "git@github.com:me/other.git"),
    ],
  },
  {
    name: "several-urls",
    steps: [
      ...origin("https://github.com/first/repo.git"),
      git("-C", "repo", "config", "--add", "remote.origin.url", "https://github.com/second/repo.git"),
    ],
  },
  {
    name: "korean-folder",
    steps: [
      git("init", "-q", "저장소"),
      git("-C", "저장소", "remote", "add", "origin", "https://github.com/T3Tools/t3code.git"),
    ],
    cwd: "저장소",
  },
  {
    name: "non-ascii-remote-name",
    steps: repo(["원격", "https://github.com/a/b.git"], ["zeta", "https://github.com/c/d.git"]),
    unsure: NON_ASCII,
  },
  {
    name: "non-ascii-url",
    steps: origin("https://github.com/owner/저장소.git"),
    unsure: NON_ASCII,
  },
  {
    name: "unknown-configured-url",
    steps: [
      ...origin("https://example.org/team/app.git"),
      config("url.https://github.com/team/.insteadOf", "https://example.org/team/"),
    ],
  },
];

const effect = realpathSync(join(checkout, "apps/server/node_modules/effect"));
const platformNode = realpathSync(join(checkout, "apps/server/node_modules/@effect/platform-node"));
const Effect = await import(pathToFileURL(join(effect, "dist/Effect.js")).href);
const Schema = await import(pathToFileURL(join(effect, "dist/Schema.js")).href);
const FileSystem = await import(pathToFileURL(join(effect, "dist/FileSystem.js")).href);
const NodeServices = await import(pathToFileURL(join(platformNode, "dist/NodeServices.js")).href);
const source = (path: string) => import(pathToFileURL(join(checkout, path)).href);
const Resolver = await source("apps/server/src/project/RepositoryIdentityResolver.ts");
const { RepositoryIdentity } = await source("packages/contracts/src/environment.ts");
const Origin = await source(
  "packages/source-control-cursor-origin/src/server/OriginSourceControlProvider.ts",
);
const { OriginCli } = await source("packages/source-control-cursor-origin/src/server/OriginCli.ts");
const { SourceControlHost } = await source(
  "packages/source-control-core/src/server/SourceControlHost.ts",
);
const encode = Schema.encodeSync(RepositoryIdentity);

const scratch = realpathSync(scratchArg);
const root = join(scratch, "cases");
const sshDir = join(scratch, "ssh");
const bin = join(scratch, "bin");
const home = join(scratch, "home");
rmSync(root, { recursive: true, force: true });
rmSync(sshDir, { recursive: true, force: true });
for (const folder of [root, sshDir, bin, home]) mkdirSync(folder, { recursive: true });
writeFileSync(join(scratch, "gitconfig"), "");
writeFileSync(join(bin, "ssh"), FAKE_SSH());
chmodSync(join(bin, "ssh"), 0o755);

// Upstream's children read `process.env`, so the scratch settings go there.
for (const name of ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"]) {
  delete process.env[name];
}
Object.assign(process.env, {
  HOME: home,
  XDG_CONFIG_HOME: join(home, ".config"),
  GIT_CONFIG_GLOBAL: join(scratch, "gitconfig"),
  GIT_CONFIG_NOSYSTEM: "1",
  FAKE_SSH_DIR: sshDir,
  PATH: `${bin}:${process.env.PATH ?? ""}`,
});

function FAKE_SSH(): string {
  return [
    "#!/bin/sh",
    "# Stands in for ssh: prints canned `ssh -G` output and never connects.",
    'if [ "$1" = "-G" ] && [ -f "$FAKE_SSH_DIR/$2" ]; then cat "$FAKE_SSH_DIR/$2"; exit 0; fi',
    'echo "fake ssh: nothing canned for $*" >&2',
    "exit 255",
    "",
  ].join("\n");
}

function build(dir: string, steps: ReadonlyArray<Step>) {
  mkdirSync(dir, { recursive: true });
  for (const step of steps) {
    if ("git" in step) {
      execFileSync("git", [...step.git], { cwd: dir, stdio: ["ignore", "ignore", "pipe"] });
    } else if ("write" in step) {
      mkdirSync(dirname(join(dir, step.write[0])), { recursive: true });
      writeFileSync(join(dir, step.write[0]), step.write[1]);
    } else if ("mkdir" in step) {
      mkdirSync(join(dir, step.mkdir), { recursive: true });
    } else {
      symlinkSync(step.symlink[0], join(dir, step.symlink[1]));
    }
  }
}

const program = Effect.gen(function* () {
  const resolver = yield* Resolver.RepositoryIdentityResolver;
  const origin = yield* Origin.make.pipe(
    // Its refine reads neither service; the provider's other methods are never called.
    Effect.provideService(OriginCli, {}),
    Effect.provideService(SourceControlHost, { git: {}, process: {} }),
  );
  const fileSystem = yield* FileSystem.FileSystem;
  const recorded = [];
  for (const testCase of cases) {
    const dir = join(root, testCase.name);
    for (const [target, output] of Object.entries(testCase.ssh ?? {})) {
      yield* fileSystem.writeFileString(join(sshDir, target), output);
    }
    build(dir, testCase.steps);
    const identity = yield* resolver.resolve(join(dir, testCase.cwd ?? "repo"));
    const refined =
      identity === null
        ? null
        : yield* origin.refineRepositoryIdentity({
            identity,
            resolveContext: () => Effect.die("Origin's refine resolves no context"),
          });
    const placeholder = (value: unknown) =>
      value === null ? null : JSON.parse(JSON.stringify(encode(value)).replaceAll(root, "<root>"));
    recorded.push({
      ...testCase,
      identity: placeholder(identity),
      refined: placeholder(refined),
    });
  }
  return recorded;
});

const recorded = await Effect.runPromise(
  program.pipe(Effect.provide(Resolver.layer), Effect.provide(NodeServices.layer)),
);
writeFileSync(out, `${JSON.stringify(recorded, null, 2)}\n`);
console.log(`recorded ${recorded.length} cases to ${out}`);
