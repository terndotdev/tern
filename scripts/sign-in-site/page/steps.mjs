// What the app's page does for each case (`cases.mjs`). A step answers `{ ok, said, detail }`:
// whether it went as a page hopes, or null when that cannot be judged, what happened in a few
// words, and what else is worth knowing, such as the engine's own error.
export const query = new URLSearchParams(location.search);
export const run = query.get("run") ?? "by-hand";
export const scheme = location.protocol.slice(0, -1);
export const app = location.origin;

/// How long a page waits for an answer: longer than anything on this computer takes.
const LIMIT = 5000;
/// How long a page that asked for a window waits to be gone, when the window took its place.
const LEAVING = LIMIT * 2;
/// How long a question may wait for the person, who is not there when a program does this.
const QUESTION = 10000;

const yes = (said, detail) => ({ ok: true, said, detail });
const no = (said, detail) => ({ ok: false, said, detail });
const unknown = (said, detail) => ({ ok: null, said, detail });
const why = (error) => `${error.name}: ${error.message}`;
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/// For a step that leaves the page, whose next page says what came of it.
const gone = new Promise(() => {});

export async function call(url, options = {}) {
  const response = await fetch(url, { cache: "no-store", signal: AbortSignal.timeout(LIMIT), ...options });
  return response.json();
}

/// Read ahead, so a step that a press starts opens its window at once.
export const origins = await call("/origins");
const { port, other } = origins[scheme];
/// What the page stores, so what an earlier page left is not taken for it.
const MARK = `${origins.token}-${scheme}`;

/// A request that failed was refused, unless it only took too long.
const failed = (error) => (error.name === "TimeoutError" ? unknown("no answer", why(error)) : no("refused", why(error)));

async function reads(url, options) {
  try {
    await call(url, options);
    return yes("read");
  } catch (error) {
    return failed(error);
  }
}

function kinds(arrived, hoped) {
  return { ok: hoped.every((kind) => arrived.includes(kind)), said: arrived.join(", ") || "none" };
}
const OWN = ["Lax", "Strict", "None"];
const WITH = { credentials: "include" };

async function cookiesInFrame(step, asked) {
  const said = await framed(`/frame?${new URLSearchParams({ key: step.key, app, ...asked })}`, step);
  return said ? { ...kinds(said.arrived, ["None"]), detail: said.access } : no("no answer");
}

/// Shows the other site's page at `path` in a frame and answers what it posts.
async function framed(path, { key }, post) {
  const frame = document.createElement("iframe");
  frame.name = "frame";
  document.getElementById("stage").replaceChildren(frame);
  const answer = posted(key, LIMIT);
  if (post) submit(other + path, frame.name);
  else frame.src = other + path;
  const said = await answer;
  // Left where it is when it said nothing, so a person can see why.
  if (said) frame.remove();
  return said;
}

/// What the other site posts about the case `key`, or undefined after `limit`.
function posted(key, limit) {
  return new Promise((resolve) => {
    const hear = ({ origin, data }) => {
      if (origin === other && data?.key === key) stop(data);
    };
    const timer = setTimeout(() => stop(undefined), limit);
    const stop = (value) => {
      clearTimeout(timer);
      removeEventListener("message", hear);
      resolve(value);
    };
    addEventListener("message", hear);
  });
}

/// Sends an empty form to `url` in `target`.
function submit(url, target) {
  const form = document.createElement("form");
  Object.assign(form, { action: url, target, method: "post" });
  document.body.append(form);
  form.submit();
  form.remove();
}

const provider = (flow, { key, back }, post) =>
  `/provider?${new URLSearchParams({ flow, run, key, app, back, ...(post && { post: 1 }) })}`;

/// The app forgets who was signed in, and keeps a `state` in its cookies until the answer comes.
const startSignIn = () => call("/sign-in/start", { method: "POST" });

async function redirect(step, post) {
  await startSignIn();
  const url = other + provider("redirect", step, post);
  if (post) submit(url, "_self");
  else location.assign(url);
  return gone;
}

async function inFrame(step, post) {
  await startSignIn();
  const said = await framed(provider("frame", step, post), step, post);
  if (!said) return no("no answer");
  return said.arrived.length > 0
    ? yes("answered, and knew the person", `its own cookies: ${said.arrived.join(", ")}`)
    : no("answered, but none of its own cookies came, so it does not know the person");
}

/// Says when the page itself goes, which a page that asked for a window never expects.
function watchLeaving(key) {
  addEventListener("pagehide", () => navigator.sendBeacon(`/left?${new URLSearchParams({ run, key })}`), { once: true });
}

async function inWindow(flow, step, post) {
  watchLeaving(step.key);
  const answer = posted(step.key, LIMIT * 2);
  // First of all: a browser forgets a press soon. With form POSTs the window opens empty and the
  // form is sent to it, as SAML and MSAL do.
  const name = `sign-in-${step.id}`;
  const url = other + provider(flow, step, post);
  const opened = open(post ? "" : url, name, "popup,width=480,height=600");
  const started = startSignIn();
  if (post) submit(url, name);
  // A page on its way out cannot finish it.
  await started.catch(() => {});
  if (!opened) {
    // Then the next page says where the window went.
    await pause(LEAVING);
    return no("no window opened");
  }
  if (flow === "message") {
    const said = await answer;
    return said ? yes("answered") : no("a window opened, but nothing came back");
  }
  const end = performance.now() + LIMIT * 2;
  while (!opened.closed) {
    if (performance.now() > end) return no("the window did not close");
    await pause(100);
  }
  const { signedIn } = await call("/session");
  return signedIn ? yes("closed, and the page is signed in") : no("closed, but the page is not signed in");
}

const openedPage = (step) => `${other}/opened?${new URLSearchParams({ run, ...step })}`;

function database() {
  return new Promise((resolve, reject) => {
    const opening = indexedDB.open("kept", 1);
    opening.onupgradeneeded = () => opening.result.createObjectStore("kept");
    opening.onsuccess = () => resolve(opening.result);
    opening.onerror = () => reject(opening.error);
  });
}

function done(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/// What is there of all the page stored, and what is not.
async function kept(hoped = ["cookie", "localStorage", "IndexedDB", "service worker"]) {
  const cookies = await call("/kept");
  const there = {
    cookie: cookies.cookie,
    "session cookie": cookies.session,
    localStorage: await tries(() => localStorage.getItem("kept") === MARK),
    IndexedDB: await tries(async () => {
      const db = await database();
      const value = await done(db.transaction("kept").objectStore("kept").get("kept"));
      db.close();
      return value === MARK;
    }),
    "service worker": await tries(works),
  };
  const names = Object.keys(there).filter((name) => there[name]);
  const missing = Object.keys(there).filter((name) => !there[name]);
  return {
    ok: hoped.every((name) => there[name]),
    said: names.join(", ") || "nothing",
    detail: missing.length > 0 ? `not there: ${missing.join(", ")}` : undefined,
  };
}

/// Whether the service worker there is the one this page's store registered.
async function works() {
  const registration = await navigator.serviceWorker.getRegistration();
  return Boolean(registration?.active?.scriptURL.endsWith(MARK));
}

async function tries(what) {
  try {
    return await what();
  } catch {
    return false;
  }
}

async function store() {
  await call("/keep", { method: "POST" });
  const refused = [];
  const keep = async (name, what) => {
    try {
      await what();
    } catch (error) {
      refused.push(`${name}: ${why(error)}`);
    }
  };
  await keep("localStorage", () => localStorage.setItem("kept", MARK));
  await keep("IndexedDB", async () => {
    const db = await database();
    await done(db.transaction("kept", "readwrite").objectStore("kept").put(MARK, "kept"));
    db.close();
  });
  await keep("service worker", async () => {
    await navigator.serviceWorker.register(`/worker.js?${MARK}`);
    const end = performance.now() + LIMIT;
    while (!(await works()) && performance.now() < end) await pause(100);
  });
  const outcome = await kept();
  return { ...outcome, detail: refused.join("; ") || outcome.detail };
}

/// What came of `question`, an answer in a few words, or that none came: the question may be on
/// screen, or the browser may never say.
async function asked(question) {
  try {
    return await Promise.race([question(), pause(QUESTION).then(() => unknown(`no answer in ${QUESTION / 1000} s`))]);
  } catch (error) {
    return no(error.name === "NotAllowedError" ? "refused" : `failed with ${error.name}`, why(error));
  }
}

const position = () =>
  new Promise((resolve) => {
    navigator.geolocation.getCurrentPosition(
      () => resolve(yes("allowed")),
      (error) => resolve(error.code === 1 ? no("refused", error.message) : unknown("not refused, but no position came", error.message)),
      // It counts from the yes on, so it ends before the wait for one does.
      { timeout: LIMIT },
    );
  });

async function media(kind, constraints) {
  if (!navigator.mediaDevices) return no("not there");
  try {
    const stream = await navigator.mediaDevices.getUserMedia(constraints);
    for (const track of stream.getTracks()) track.stop();
    return yes("allowed");
  } catch (error) {
    // Without one, some engines say so before they ask or refuse. For WebKit then no device meets
    // the constraints, of which there are none.
    if (["NotFoundError", "OverconstrainedError"].includes(error.name)) return unknown(`this computer has no ${kind}`, why(error));
    throw error;
  }
}

async function makePasskey() {
  if (!window.PublicKeyCredential) return no("not there");
  const bytes = (length) => crypto.getRandomValues(new Uint8Array(length));
  await navigator.credentials.create({
    publicKey: {
      challenge: bytes(32),
      rp: { name: "Sign-in test site" },
      user: { id: bytes(16), name: "ada", displayName: "Ada, who is made up" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }, { type: "public-key", alg: -257 }],
      // Longer than the wait for an answer, since a browser says "refused" when this ends.
      timeout: QUESTION * 2,
    },
    signal: AbortSignal.timeout(QUESTION + 1000),
  });
  return yes("made");
}

async function passkeySupport() {
  const { PublicKeyCredential } = window;
  if (!PublicKeyCredential) return no("not there");
  const has = await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();
  return has ? yes("there, and this computer can make them") : unknown("there, but this computer has none of its own");
}

async function agent() {
  const brands = await navigator.userAgentData?.getHighEntropyValues(["fullVersionList"]).catch(() => undefined);
  const detail = brands?.fullVersionList?.map(({ brand, version }) => `${brand} ${version}`).join(", ");
  return unknown(navigator.userAgent, detail);
}

/// Each case's step, by its id. One gets its `id`, its `key` on the site and the address to come
/// `back` to when it leaves the page.
export const STEPS = {
  "cors-port": () => reads(`${port}/api/open`),
  "cors-loopback": () => reads(`${other}/api/open`),
  "cors-lan": () =>
    origins.lan ? reads(`${origins.lan}/api/open`) : unknown("not tried: the site was given no such address"),
  "cors-mixed": () => reads(`${origins.http.port}/api/open`),
  "cors-preflight": async () => {
    const url = `${other}/api/open?nonce=${crypto.randomUUID()}`;
    try {
      const { preflight } = await call(url, { method: "PUT", headers: { "x-sign-in-site": "1" } });
      return preflight ? yes("read") : no("read, with no preflight");
    } catch (error) {
      return failed(error);
    }
  },
  "cors-credentials": () => reads(`${other}/api/open`, WITH),
  "cors-closed": async () => {
    const outcome = await reads(`${other}/api/closed`);
    if (outcome.ok === null) return outcome;
    return { ...outcome, ok: !outcome.ok };
  },

  "cookies-own": async () => {
    await call("/api/set?prefix=own", { method: "POST" });
    return kinds((await call("/api/cookies?prefix=own")).arrived, OWN);
  },
  "cookies-port": async () => kinds((await call(`${port}/api/cookies?prefix=own`, WITH)).arrived, OWN),
  "cookies-visit": async ({ key, back }) => {
    location.assign(`${other}/visit?${new URLSearchParams({ run, key, back })}`);
    return gone;
  },
  "cookies-fetch": async () => kinds((await call(`${other}/api/cookies?prefix=visited`, WITH)).arrived, ["None"]),
  "cookies-frame": (step) => cookiesInFrame(step, { prefix: "visited" }),
  "cookies-fetch-set": async () => {
    await call(`${other}/api/set?prefix=fetched`, { method: "POST", ...WITH });
    return kinds((await call(`${other}/api/cookies?prefix=fetched`, WITH)).arrived, ["None"]);
  },
  "cookies-frame-set": (step) => cookiesInFrame(step, { prefix: "framed", set: 1 }),

  redirect: (step) => redirect(step, false),
  "redirect-post": (step) => redirect(step, true),
  message: (step) => inWindow("message", step, false),
  "message-post": (step) => inWindow("message", step, true),
  close: (step) => inWindow("close", step, false),
  "close-post": (step) => inWindow("close", step, true),
  frame: (step) => inFrame(step, false),
  "frame-post": (step) => inFrame(step, true),
  link: async ({ key }) => {
    watchLeaving(key);
    const link = document.createElement("a");
    Object.assign(link, { href: openedPage({ key }), target: "_blank" });
    document.body.append(link);
    link.click();
    link.remove();
    await pause(LEAVING);
    return no("nothing opened");
  },
  unasked: async ({ key, back }) => {
    watchLeaving(key);
    // A person's press on its button would count for the window as well, so let it pass.
    if (navigator.userActivation?.isActive) await pause(LIMIT + 1000);
    // With where to go on, since nobody is there to come back.
    const opened = open(openedPage({ key, back, unasked: 1 }));
    await pause(LEAVING);
    return opened ? no("a window opened") : yes("no window opened");
  },

  store,
  "kept-reload": async ({ id, key, back }) => {
    if (sessionStorage.getItem(key)) {
      sessionStorage.removeItem(key);
      return kept();
    }
    sessionStorage.setItem(key, "1");
    // It loads as it was, to do this case again and then the rest.
    const again = new URL(back);
    again.searchParams.set("cases", [id, again.searchParams.get("cases")].filter(Boolean).join());
    history.replaceState(null, "", again);
    location.reload();
    return gone;
  },
  "kept-tab": () => kept(),
  "kept-restart": () => kept(),

  location: () => asked(position),
  camera: () => asked(() => media("camera", { video: true })),
  microphone: () => asked(() => media("microphone", { audio: true })),
  "clipboard-write": () =>
    asked(async () => {
      await navigator.clipboard.writeText("tern sign-in test site");
      return yes("allowed");
    }),
  "clipboard-read": () =>
    asked(async () => {
      await navigator.clipboard.readText();
      return yes("allowed");
    }),
  notifications: () =>
    asked(async () => {
      if (!window.Notification) return no("not there");
      const answer = await Notification.requestPermission();
      return answer === "granted" ? yes("allowed") : no("refused", `the browser answered ${answer}`);
    }),
  "passkey-support": passkeySupport,
  passkey: () => asked(makePasskey),
  agent,
};
