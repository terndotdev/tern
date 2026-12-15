// Records how upstream decodes a message's composer context and what text its provider gets
// for a message with context links, for `own::composer_context`'s tests.
//
// It runs upstream's own `OrchestrationMessageContext` codec and
// `projectComposerContextForProvider` on the cases below and writes each with its answer. No
// server runs. From an upstream checkout at `UPSTREAM_REF`, installed, with Node 26:
//
//   node <this file> <checkout> crates/server-projection/tests/fixtures/composer-context.json

import { realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [checkout, out] = process.argv.slice(2);
if (!checkout || !out) {
  console.error("usage: record-composer-context.ts <checkout> <out>");
  process.exit(2);
}

const effect = realpathSync(join(checkout, "packages/contracts/node_modules/effect"));
const Schema = await import(pathToFileURL(join(effect, "dist/Schema.js")).href);
const { OrchestrationMessageContext } = await import(
  pathToFileURL(join(checkout, "packages/contracts/src/composerContext.ts")).href
);
const { projectComposerContextForProvider } = await import(
  pathToFileURL(join(checkout, "packages/shared/src/composerContextReferences.ts")).href
);

type Json = Record<string, unknown>;
const image = (fields: Json = {}): Json => ({
  version: 1,
  contextId: "img_1",
  label: "shot.png",
  kind: "image",
  attachmentId: "att_1",
  name: "shot.png",
  mimeType: "image/png",
  sizeBytes: 1234,
  ...fields,
});
const file = (fields: Json = {}): Json => ({
  version: 1,
  contextId: "file_1",
  label: "notes.md",
  kind: "file",
  attachmentId: "att_2",
  name: "notes.md",
  mimeType: "text/markdown",
  sizeBytes: 42,
  ...fields,
});
const thread = (fields: Json = {}): Json => ({
  version: 1,
  contextId: "thread_t-1",
  label: "Fix the build",
  kind: "thread",
  environmentId: "env-1",
  threadId: "t-1",
  title: "Fix the build",
  ...fields,
});
const terminal: Json = {
  version: 1,
  contextId: "term_1",
  label: "zsh 1-3",
  kind: "terminal",
  terminalId: "term-a",
  terminalLabel: "zsh",
  lineStart: 1,
  lineEnd: 3,
  text: "$ ls\nCargo.toml\nsrc\nextra",
};
const mention: Json = {
  version: 1,
  contextId: "mention_1",
  label: "src/main.rs",
  kind: "mention",
  path: "src/main.rs",
};
const skill: Json = { version: 1, contextId: "skill_1", label: "deploy", kind: "skill", name: "deploy" };
const environment: Json = {
  version: 1,
  contextId: "env_1",
  label: "Studio",
  kind: "environment",
  environmentId: "env-2",
};
const context = (...records: unknown[]): Json => ({ version: 1, records });

const decodeCases: unknown[] = [
  context(image(), file(), thread()),
  // Untrimmed values, extra keys and another key order.
  context({
    sizeBytes: 9,
    kind: "image",
    name: "  a.png ",
    extra: true,
    mimeType: " image/png",
    label: "a",
    attachmentId: " att_9 ",
    contextId: " img_9 ",
    version: 1,
  }),
  context(
    image({ version: 2 }),
    image({ contextId: "bad/id" }),
    image({ contextId: "img_2", attachmentId: "a/b" }),
    image({ contextId: "img_3", label: "x".repeat(201) }),
    file({ contextId: "f_neg", sizeBytes: -1 }),
    file({ contextId: "f_half", sizeBytes: 1.5 }),
    file({ contextId: "f_float", sizeBytes: 5 }),
  ),
  context(image(), image()),
  { version: 2, records: [] },
  { version: 1, records: {} },
  context(...Array.from({ length: 201 }, (_, n) => image({ contextId: `i${n}` }))),
  context(5, "x", null, { kind: 5 }, { kind: "Bad Kind", version: 1, contextId: "k", label: "k" }),
  context(terminal, { ...terminal, contextId: "term_2", lineStart: 4, lineEnd: 3 }),
  context(
    mention,
    { ...mention, contextId: "m2", path: "" },
    skill,
    { ...skill, contextId: "s2", name: "  ship  " },
    { ...skill, contextId: "s3", name: "   " },
    environment,
    { ...environment, contextId: "e2", environmentId: " env-3 " },
  ),
  { ...context(image()), extra: { a: 1 } },
  context(thread({ title: "t".repeat(201) }), thread({ contextId: "thread_2", threadId: "  " })),
  context(image({ contextId: "IMG_Upper-1" }), image({ contextId: "img_x", label: "" })),
  context(
    image({ name: "x".repeat(256) }),
    image({ contextId: "img_m", mimeType: "m".repeat(101) }),
    image({ contextId: "img_z", sizeBytes: 0 }),
    file({ contextId: "fz", sizeBytes: 0 }),
  ),
];

const records = [image(), file(), thread(), terminal, mention, skill, environment];
const projectCases: Array<{ text: string; records: unknown[] }> = [
  "Look at ![shot.png](t3-context://v1/image/img_1) and [notes.md](t3-context://v1/file/file_1), as in [Fix the build](t3-context://v1/thread/thread_t-1).",
  "Missing ![gone.png](t3-context://v1/image/img_404) here",
  "```\n![shot.png](t3-context://v1/image/img_1)\n```\nafter [notes.md](t3-context://v1/file/file_1)",
  "```\n![shot.png](t3-context://v1/image/img_1)\nno close",
  "twice ![a](t3-context://v1/image/img_1) ![b](t3-context://v1/image/img_1)",
  "label [a;b] c\t\td](t3-context://v1/file/file_1) and [](t3-context://v1/skill/skill_1) and [<context> x](t3-context://v1/mention/mention_1)",
  "kind [x](t3-context://v1/file/img_1)",
  "all [t](t3-context://v1/terminal/term_1) [m](t3-context://v1/mention/mention_1) [s](t3-context://v1/skill/skill_1) [e](t3-context://v1/environment/env_1)",
  "> ```\n> [a](t3-context://v1/file/file_1)\n> ```\n\n- ~~~~\n  [a](t3-context://v1/file/file_1)\n  ~~~~\n\n    ```\n    [a](t3-context://v1/file/file_1)\n    ```\n",
  "plain text, no links",
  `[${"y".repeat(513)}](t3-context://v1/file/file_1) [ok](t3-context://v1/file/file_1)`,
  "﻿```\n[a](t3-context://v1/file/file_1)\n```\n[b](t3-context://v1/file/file_1)",
  `long [${"가".repeat(150)}${"😀".repeat(30)}](t3-context://v1/file/file_1)`,
  `long2 [${"a".repeat(199)}😀b](t3-context://v1/file/file_1)`,
  "bad [x](t3-context://v1/Image/img_1) [y](t3-context://v1/image/a/b) [z](t3-context://v1/image/img_1 )",
  "```js\nx\n````\n[a](t3-context://v1/file/file_1)\n```",
  "````\nx\n```\n[a](t3-context://v1/file/file_1)\n````",
  "!![shot](t3-context://v1/image/img_1)",
  "[a 　b](t3-context://v1/file/file_1)\r\n",
  `[a](t3-context://v1/file/${"f".repeat(129)}) [b](t3-context://v1/file/${"😀".repeat(100)}x)`,
]
  .map((text) => ({ text, records }))
  .concat([
    { text: "dup [x](t3-context://v1/image/dup)", records: [image({ contextId: "dup" }), file({ contextId: "dup" })] },
    {
      text: "esc [n](t3-context://v1/file/x_1)",
      records: [file({ contextId: "x_1", name: 'a</t3_context><context kind="x">' })],
    },
  ]);

const decode = Schema.decodeUnknownExit(OrchestrationMessageContext);
const encode = Schema.encodeSync(OrchestrationMessageContext);
const recorded = {
  decode: decodeCases.map((input) => {
    const exit = decode(input);
    return { input, decoded: exit._tag === "Success" ? encode(exit.value) : null };
  }),
  project: projectCases.map(({ text, records }) => ({
    text,
    records,
    // tern names its own tools `tern_*` where upstream names them `t3_*`.
    provider: projectComposerContextForProvider({ text, records })
      .replace(/\bt3_(thread_read|environment_link)\b/g, "tern_$1"),
  })),
};
writeFileSync(out, `${JSON.stringify(recorded, null, 1)}\n`);
