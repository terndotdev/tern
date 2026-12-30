// The app's page: it lists the cases, does those its address names one after another, and does one
// when its button is pressed. What came of each is on the site, so it outlives the page.
import { CASES, triedOn } from "/cases.mjs";
import { STEPS, app, call, keys, origins, query, run, scheme } from "/steps.mjs";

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
const begin = (id, more) => call(`/begin?${new URLSearchParams({ run, key: keyOf(id), ...more })}`, { method: "POST", keepalive: true });
const resultsNow = () => call(`/results?${new URLSearchParams({ run })}`);
const known = new Map(CASES.map((it) => [it.id, it]));

async function show() {
  const results = await resultsNow();
  for (const [id, { mark, said }] of rows) {
    const found = results[keyOf(id)];
    mark.textContent = found ? (found.ok === null ? "–" : found.ok ? "✓" : "✗") : "";
    said.replaceChildren(found?.said ?? "");
    if (found?.detail) said.append(cell("br"), cell("small", found.detail));
  }
}

/// What to do before a case that needs the case `needs`, when that was not done.
async function missing(needs) {
  if ((await resultsNow())[keyOf(needs)]) return undefined;
  return { ok: null, said: `not tried: it needs "${known.get(needs).title}" first` };
}

/// Does the case `it`. A step that leaves the page never ends here: the page it leads to says what
/// came of it, and comes back to do `rest`.
async function start(it, rest = []) {
  const { id, press } = it;
  const unfelt = press && navigator.userActivation?.isActive === false;
  const begun = begin(id, unfelt && { unfelt: 1 });
  // A press is good for a window only while it is fresh.
  if (!press) await begun;
  const back = new URL(app);
  back.search = new URLSearchParams({ run, ...(rest.length > 0 && { cases: rest.join() }) });
  let outcome;
  try {
    // A step with nothing to look up first starts at once, while the press still counts.
    if (isPasskeyRequest(id)) outcome = await askPasskey(id);
    else if (it.needs) outcome = await missing(it.needs);
    outcome ??= await STEPS[id]({ id, key: keyOf(id), back: back.href });
    await begun;
  } catch (error) {
    // The step broke, which says nothing of what the browser allows.
    outcome = { ok: null, said: "failed" };
    if (!id.startsWith("passkey")) outcome.detail = `${error.name}: ${error.message}`;
  }
  await fetch(`/record?${new URLSearchParams({ run, key: keyOf(id) })}`, { method: "POST", body: JSON.stringify(outcome) });
  await show();
}

const isPasskeyRequest = (id) => id === "passkey" || id === "passkey-use";

// Check the id in this page while the press still counts. A past result has no id.
async function askPasskey(id) {
  // Keep the two rows together. A new registration replaces the previous one, even on failure.
  const buttons = document.querySelectorAll("#try-passkey, #try-passkey-use, #forget");
  for (const button of buttons) button.disabled = true;
  try {
    const [outcome] = await Promise.all([STEPS[id](), id === "passkey" && begin("passkey-use")]);
    return outcome;
  } finally {
    for (const button of buttons) button.disabled = false;
  }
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
  if (it.id === "passkey-support") {
    const fallback = cell("button", "Sign in by redirect");
    fallback.id = "passkey-fallback";
    fallback.addEventListener("click", () => start(known.get("redirect")));
    const note = cell("td", "Use a disposable system only. Making a passkey can save it for Ada on your device. ",
      "Try using it here before leaving the page. To try another way, press ", fallback, " and see By redirect above.");
    note.colSpan = 4;
    table.append(row([note]));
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
  keys.forget();
  for (const { id } of tried) await begin(id);
  await show();
});

addEventListener("pagehide", keys.forget);
await show();
// A link to the site cannot start a passkey request.
const left = (query.get("cases") ?? "").split(",").filter((id) => id in STEPS && !isPasskeyRequest(id));
// What is left goes on after a reload by hand only when asked again.
if (left.length > 0) history.replaceState(null, "", `/?${new URLSearchParams({ run })}`);
while (left.length > 0) await start(known.get(left.shift()), left);
