// The app's page: it lists the cases, does those its address names one after another, and does one
// when its button is pressed. What came of each is on the site, so it outlives the page.
import { CASES, triedOn } from "/cases.mjs";
import { STEPS, app, call, origins, query, run, scheme } from "/steps.mjs";

const rows = new Map();
const row = (cells) => {
  const tr = document.createElement("tr");
  tr.append(...cells);
  return tr;
};
const cell = (tag, ...content) => {
  const element = document.createElement(tag);
  element.append(...content);
  return element;
};
// The titles mark what is code as Markdown does.
const titled = (title) => title.split("`").map((text, index) => (index % 2 ? cell("code", text) : text));

const keyOf = (id) => `${scheme}:${id}`;
const site = (path, id) => call(`${path}?${new URLSearchParams({ run, key: keyOf(id) })}`, { method: "POST" });

async function show() {
  const results = await call(`/results?${new URLSearchParams({ run })}`);
  for (const [id, { mark, said }] of rows) {
    const found = results[keyOf(id)];
    mark.textContent = found ? (found.ok === null ? "–" : found.ok ? "✓" : "✗") : "";
    said.replaceChildren(found?.said ?? "");
    if (found?.detail) said.append(cell("br"), cell("small", found.detail));
  }
}

/// Does the case `id`. A step that leaves the page never ends here: the page it leads to says what
/// came of it, and comes back to do `rest`.
async function start({ id, press }, rest = []) {
  const begun = site("/begin", id);
  const unfelt = press && navigator.userActivation?.isActive === false;
  // A press is good for a window only while it is fresh.
  if (!press) await begun;
  const back = new URL(app);
  back.search = new URLSearchParams({ run, ...(rest.length > 0 && { cases: rest.join() }) });
  let outcome;
  try {
    outcome = await STEPS[id]({ id, key: keyOf(id), back: back.href });
    await begun;
  } catch (error) {
    outcome = { ok: false, said: "failed", detail: `${error.name}: ${error.message}` };
  }
  if (unfelt) {
    outcome.detail = [outcome.detail, "the browser did not count the press as a person's"].filter(Boolean).join("; ");
  }
  await fetch(`/record?${new URLSearchParams({ run, key: keyOf(id) })}`, { method: "POST", body: JSON.stringify(outcome) });
  await show();
}

const tried = CASES.filter((it) => triedOn(it, scheme));
const table = document.getElementById("cases");
let group;
for (const it of tried) {
  if (it.group !== group) {
    group = it.group;
    const head = cell("th", group);
    head.colSpan = 4;
    table.append(row([head]));
  }
  const button = cell("button", "Try");
  button.id = `try-${it.id}`;
  button.addEventListener("click", () => start(it));
  const mark = cell("td");
  const said = cell("td");
  rows.set(it.id, { mark, said });
  table.append(row([cell("td", ...titled(it.title)), mark, said, cell("td", button)]));
}
for (const name of ["app", "port", "other"]) document.getElementById(name).textContent = origins[scheme][name];
const twin = scheme === "http" ? "https" : "http";
const other = document.getElementById("scheme");
other.href = `${origins[twin].app}/?${new URLSearchParams({ run })}`;
other.textContent = `The same over ${twin.toUpperCase()}`;
document.getElementById("all").addEventListener("click", () => {
  const cases = tried.filter((it) => !it.press && !it.asks && !it.by).map((it) => it.id);
  location.search = new URLSearchParams({ run, cases: cases.join() });
});
document.getElementById("forget").addEventListener("click", async () => {
  for (const { id } of tried) await site("/begin", id);
  await show();
});

await show();
const left = (query.get("cases") ?? "").split(",").filter((id) => id in STEPS);
// What is left goes on after a reload by hand only when asked again.
if (left.length > 0) history.replaceState(null, "", `/?${new URLSearchParams({ run })}`);
while (left.length > 0) await start({ id: left.shift() }, left);
