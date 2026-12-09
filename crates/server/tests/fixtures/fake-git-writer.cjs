// The harness installs this as the Codex binary with a private LOG per server.
const fs = require("node:fs");
const args = process.argv.slice(2);

if (args[0] === "--version") {
  console.log("codex-cli 0.130.0");
  process.exit(0);
}
if (args.includes("mcp") && args.includes("list")) {
  console.log("[]");
  process.exit(0);
}
if (!args.includes("exec")) process.exit(1);

const input = fs.readFileSync(0, "utf8");
const schema = JSON.parse(fs.readFileSync(args[args.indexOf("--output-schema") + 1], "utf8"));
const known = {
  subject: "Add the harness change",
  title: "Add the harness change",
  body: "Explains the harness change.",
  branch: "harness-change",
};
const output = Object.fromEntries(Object.keys(schema.properties).map((key) => [key, known[key]]));
fs.appendFileSync(LOG, JSON.stringify({ model: "codex", prompt: input }) + "\n");
fs.writeFileSync(args[args.indexOf("--output-last-message") + 1], JSON.stringify(output));
