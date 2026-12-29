// The results as Markdown: a row for each case and a column for each browser.
import { CASES, triedOn } from "../sign-in-site/page/cases.mjs";

/// What the browser does before there is a page, so the site cannot list it.
export const OUTSIDE = [
  { group: "HTTPS", id: "certificate", title: "A page whose certificate is its own", https: true },
  { group: "Names itself", id: "google", title: "Google's sign-in page", once: true },
];
const LISTED = [OUTSIDE[0], ...CASES, OUTSIDE[1]];

const MARKS = new Map([[true, "✓"], [false, "✗"], [null, "–"]]);
const cell = (text) => text.replaceAll("|", "\\|").replaceAll("\n", " ");

/// `measured` is what `measure-sign-ins.mjs` wrote, from any number of runs. Runs of one browser on
/// one system share a column, and a cell where they differ says each.
export function table(measured) {
  const columns = Map.groupBy(measured, ({ name, system }) => `${name}, ${system.split(" ")[0]}`);
  const lines = [
    `| | ${[...columns.keys()].map(cell).join(" | ")} |`,
    `| --- |${" --- |".repeat(columns.size)}`,
  ];
  let group;
  const tried = new Set(measured.flatMap(({ results }) => Object.keys(results).map((key) => key.split(":")[1])));
  for (const it of LISTED.filter(({ id }) => tried.has(id))) {
    if (it.group !== group) {
      group = it.group;
      lines.push(`| **${group}** |${" |".repeat(columns.size)}`);
    }
    const cells = [...columns.values()].map((runs) => cell(result(it, runs)));
    lines.push(`| ${cell(it.title)} | ${cells.join(" | ")} |`);
  }
  lines.push("", "| Measured | System | Version | Runs |", "| --- | --- | --- | --- |");
  for (const runs of columns.values()) {
    const all = (value) => [...new Set(runs.map(value).filter(Boolean))].map(cell).join(", ");
    lines.push(`| ${cell(runs[0].name)} | ${all((run) => run.system)} | ${all((run) => run.version)} | ${runs.length}, ${all((run) => run.date)} |`);
  }
  return `${lines.join("\n")}\n`;
}

function result(it, runs) {
  const over = ["http", "https"]
    .filter((scheme) => triedOn(it, scheme))
    .map((scheme) => {
      const said = runs.map(({ results }) => results[`${scheme}:${it.id}`]).filter(Boolean)
        .map(({ ok, said }) => `${MARKS.get(ok)} ${said}`);
      const different = [...new Set(said)];
      const text = different.join(", in another run ") || "– not measured";
      return { scheme, text };
    });
  const [first, second] = over;
  if (!second || first.text === second.text) return first.text;
  return over.map(({ scheme, text }) => `${scheme.toUpperCase()}: ${text}`).join("<br>");
}
