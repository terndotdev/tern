// The pages that are not the app's own: the other site, open as the page or in a frame, the made-up
// provider, and where its answer leads. What each is for came with it (`told`).
const told = JSON.parse(document.getElementById("told").textContent);
const query = new URLSearchParams({ run: told.run ?? "", key: told.key ?? "" });
document.getElementById("host").textContent = location.origin;
const say = (text) => (document.getElementById("says").textContent = text);
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/// Long enough to be read as a page of its own by the browser, and by a person who looks.
const SEEN = 300;
const list = (kinds) => kinds.join(", ") || "none";

const record = (outcome) => fetch(`/record?${query}`, { method: "POST", body: JSON.stringify(outcome) });

/// Whether the app's page that asked for this window is gone, which it says as it goes.
async function askerLeft() {
  // That can take a moment to arrive, longer over HTTPS.
  for (const end = performance.now() + 2000; performance.now() < end; await pause(100)) {
    if ((await (await fetch(`/left?${query}`, { cache: "no-store" })).json()).left) return true;
  }
  return false;
}

/// Says why this window cannot answer the page that asked for it.
async function lost() {
  const said = (await askerLeft())
    ? "opened in the tab itself, so the page that asked is gone"
    : "opened in a window with no way back to the page that asked";
  say(said);
  await record({ ok: false, said });
}

function post(url) {
  const form = document.createElement("form");
  Object.assign(form, { action: url, method: "post" });
  document.body.append(form);
  form.submit();
}

const DOES = {
  async visit() {
    say("This site set its cookies, and loads again to see which it gets back.");
    await pause(SEEN);
    const again = new URL(location.href);
    again.searchParams.set("again", "1");
    location.replace(again);
  },
  async return() {
    say(told.text);
    await pause(SEEN);
    location.replace(told.back);
  },
  async frame() {
    // Which cookies a frame sets show in the next request it makes.
    const { arrived } = await (await fetch(`/api/cookies?prefix=${told.prefix}`, { cache: "no-store" })).json();
    const access = await document.hasStorageAccess?.();
    say(`Came with this frame: ${list(told.arrived)}. With a request of its own: ${list(arrived)}.`);
    const allowed = access === undefined ? undefined : `document.hasStorageAccess() is ${access}`;
    parent.postMessage({ key: told.key, arrived, access: allowed }, new URL(told.app).origin);
  },
  async opened() {
    if (opener) {
      say("This window can answer the page that opened it.");
      await record({ ok: !told.unasked, said: "opened in a window that can answer the page" });
      close();
      return;
    }
    if (await askerLeft()) {
      await lost();
      if (told.back) location.replace(told.back);
      return;
    }
    say("This is a tab of its own.");
    await record({ ok: !told.unasked, said: "opened in a tab of its own" });
  },
  async provider() {
    say(`Ada, who is made up, signs in here with no password. Cookies this provider got: ${list(told.arrived)}.`);
    await pause(SEEN);
    if (told.flow === "redirect" || told.flow === "close") {
      if (told.post) post(told.callback);
      else location.assign(told.callback);
      return;
    }
    if (told.again) return post(told.again);
    const to = told.flow === "frame" ? parent : opener;
    if (!to) return lost();
    to.postMessage({ key: told.key, arrived: told.arrived }, told.app);
    if (told.flow === "message") close();
  },
  async "signed-in"() {
    say(`${told.text}.`);
    if (told.flow === "redirect") {
      await pause(SEEN);
      location.replace(told.back);
      return;
    }
    // A window a page opened closes itself here, and the page that opened it sees that.
    close();
    await pause(1000);
    await lost();
  },
};
await DOES[told.does]();
