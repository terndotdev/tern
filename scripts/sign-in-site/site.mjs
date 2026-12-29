// The test site: an app, its API and a made-up sign-in provider in one server, on two hosts that
// browsers take for two sites, `localhost` and `127.0.0.1`, each over HTTP and HTTPS. It listens on
// loopback alone, keeps everything in memory and asks for no password.
import { randomBytes } from "node:crypto";
import * as fs from "node:fs";
import * as http from "node:http";
import * as https from "node:https";
import { fileURLToPath } from "node:url";
import { selfSigned } from "./certificate.mjs";

const PAGE = new URL("page/", import.meta.url);
const TYPES = { ".html": "text/html", ".mjs": "text/javascript", ".js": "text/javascript", ".css": "text/css" };

// One cookie of each kind a site can set, by the name the table gives it. All but a session cookie
// last a day, so a browser that drops them at its end did so on its own.
const DAY = "Path=/; Max-Age=86400";
const KINDS = {
  unmarked: DAY,
  Lax: `${DAY}; SameSite=Lax`,
  Strict: `${DAY}; SameSite=Strict`,
  None: `${DAY}; SameSite=None; Secure`,
  Insecure: `${DAY}; SameSite=None`,
  Partitioned: `${DAY}; SameSite=None; Secure; Partitioned`,
};

/// Starts the site. `ports` are four to listen on, in the order HTTP, HTTP for the API, HTTPS and
/// HTTPS for the API, or 0 for any that is free. `lan` is an origin of the local network that
/// something else forwards to the HTTP API, since the site itself never listens there.
export async function startSite({ ports = [0, 0, 0, 0], lan } = {}) {
  const certificate = selfSigned();
  // In the name or the value of all that is stored, with the scheme, so nothing an earlier start of
  // the site left in a browser, or a page over HTTP for one over HTTPS, is taken for its own.
  const token = randomBytes(4).toString("hex");
  const runs = new Map();
  const waiting = new Set();
  const preflights = new Set();
  const servers = [];

  const of = (run) => {
    if (!runs.has(run)) runs.set(run, { results: {}, left: new Set(), unfelt: new Set() });
    return runs.get(run);
  };

  /// Keeps what came of `key` in `run`: the first answer, since a page that is slow to go can
  /// still say it got nothing after the next one said why.
  function record(run, key, outcome) {
    const { results, unfelt } = of(run);
    // Then it says nothing of what a person's press would do, unless it went well without.
    results[key] ??= unfelt.has(key)
      ? { ...outcome, ok: outcome.ok || null, said: `${outcome.said}, after a press the browser did not count as a person's` }
      : outcome;
    for (const wait of waiting) wait();
  }

  function forget(run, key) {
    delete of(run).results[key];
    of(run).left.delete(key);
    of(run).unfelt.delete(key);
  }

  /// What came of `key`, or undefined after `limit` milliseconds without an answer.
  function result(run, key, limit) {
    return new Promise((resolve) => {
      const look = (late) => {
        const found = of(run).results[key];
        if (!found && late !== true) return;
        clearTimeout(timer);
        waiting.delete(look);
        resolve(found);
      };
      const timer = setTimeout(look, limit, true);
      waiting.add(look);
      look();
    });
  }

  async function answer(request, response) {
    const secure = Boolean(request.socket.encrypted);
    const url = new URL(request.url, `${secure ? "https" : "http"}://${request.headers.host}`);
    const query = Object.fromEntries(url.searchParams);
    const { run = "by-hand", key = "" } = query;
    const mark = `${token}-${secure ? "https" : "http"}-`;
    const setCookie = (name, rest) => `${mark}${name}=1; ${rest}`;
    const setKinds = (prefix) => Object.entries(KINDS).map(([kind, rest]) => setCookie(`${prefix}-${kind}`, rest));
    const cookies = (request.headers.cookie ?? "").split(";").map((pair) => pair.split("=")[0].trim())
      .filter((name) => name.startsWith(mark)).map((name) => name.slice(mark.length));
    /// The kinds of the cookies named `prefix` that came.
    const arrived = (prefix) => Object.keys(KINDS).filter((kind) => cookies.includes(`${prefix}-${kind}`));
    const send = (status, headers = {}, body = "") => {
      response.writeHead(status, { "cache-control": "no-store", ...headers });
      response.end(body);
    };
    const json = (value, headers) =>
      send(200, { "content-type": "application/json", ...headers }, JSON.stringify(value));
    // A page of another site or of a window, which `elsewhere.mjs` works by what it is `told`.
    const page = (told, headers) => {
      const text = JSON.stringify(told).replaceAll("<", "\\u003c");
      send(200, { "content-type": "text/html; charset=utf-8", ...headers },
        read("elsewhere.html").toString().replace("TOLD", () => text));
    };
    const { origin } = request.headers;
    const allowed = origin
      ? { "access-control-allow-origin": origin, "access-control-allow-credentials": "true", vary: "origin" }
      : {};
    // Only its own pages are gone back to, so no link to the site leads anywhere else.
    const own = (address) => {
      const to = new URL(address ?? "/", url);
      if (!hosts.has(to.origin)) throw new Refused(`${to.origin} is not the test site`);
      return to.href;
    };

    switch (url.pathname) {
      case "/":
        return send(200, { "content-type": "text/html; charset=utf-8" }, read("index.html"));
      case "/origins":
        return json({ ...origins, token });
      case "/results":
        return json(of(run).results);
      case "/begin":
        forget(run, key);
        if (query.unfelt) of(run).unfelt.add(key);
        return json({});
      case "/record":
        record(run, key, JSON.parse(await body(request)));
        return json({});
      // An app page that asked for a window says when it goes itself.
      case "/left":
        if (request.method === "POST") of(run).left.add(key);
        return json({ left: of(run).left.has(key) });

      case "/api/open":
        if (request.method === "OPTIONS") {
          preflights.add(query.nonce);
          return send(204, {
            ...allowed,
            "access-control-allow-methods": "GET, PUT, POST",
            "access-control-allow-headers": "x-sign-in-site",
            // What Chromium asks before a page of a wider network reaches a narrower one.
            "access-control-allow-private-network": "true",
          });
        }
        return json({ preflight: preflights.delete(query.nonce) }, allowed);
      case "/api/closed":
        return json({ closed: true });
      case "/api/set":
        return json({}, { ...allowed, "set-cookie": setKinds(query.prefix) });
      case "/api/cookies":
        return json({ arrived: arrived(query.prefix) }, allowed);

      // Another site open as the page: it sets its cookies, loads again and says which came back.
      case "/visit":
        if (!query.again) return page({ does: "visit" }, { "set-cookie": setKinds("visited") });
        record(run, key, kinds(arrived("visited"), ["Lax", "Strict", "None"]));
        return page({ does: "return", back: own(query.back), text: `Came back: ${arrived("visited").join(", ") || "no cookie"}.` });
      case "/frame":
        return page(
          { does: "frame", app: own(query.app), key, prefix: query.prefix, arrived: arrived(query.prefix) },
          query.set ? { "set-cookie": setKinds(query.prefix) } : {},
        );
      case "/opened":
        return page({ does: "opened", run, key, back: query.back && own(query.back), unasked: Boolean(query.unasked) });

      // Before a sign-in the app keeps a `state` in a cookie, and forgets who was signed in.
      case "/sign-in/start":
        return json({}, { "set-cookie": [...setKinds("state"), setCookie("session", "Path=/; Max-Age=0")] });
      // The provider. With form POSTs, as SAML and `response_mode=form_post` use, the app's request,
      // the provider's own form and its answer are each one.
      case "/provider": {
        const { flow, post, step } = query;
        const to = new URL("/callback", own(query.app));
        for (const name of ["run", "key", "flow", "back"]) if (query[name]) to.searchParams.set(name, query[name]);
        const again = post && !step ? `${url.pathname}${url.search}&step=2` : undefined;
        return page({
          does: "provider", flow, run, key, again, app: new URL(own(query.app)).origin, post: Boolean(post),
          callback: to.href, arrived: arrived("visited"),
        });
      }
      // The provider's answer reaches the app, which signs the person in and looks at the page after.
      case "/callback": {
        const next = new URL("/signed-in", url);
        next.search = url.search;
        next.searchParams.set("arrived", arrived("state").join());
        return send(303, { location: next.href, "set-cookie": setCookie("session", "Path=/; HttpOnly; SameSite=Lax") });
      }
      case "/signed-in": {
        const outcome = signedIn(cookies.includes("session"), query.arrived);
        if (query.flow === "redirect") record(run, key, outcome);
        return page({ does: "signed-in", flow: query.flow, run, key, back: own(query.back), text: outcome.said, outcome });
      }
      case "/session":
        return json({ signedIn: cookies.includes("session") });

      case "/keep":
        return json({}, { "set-cookie": [setCookie("kept", `${DAY}; SameSite=Lax`), setCookie("kept-session", "Path=/; SameSite=Lax")] });
      case "/kept":
        return json({ cookie: cookies.includes("kept"), session: cookies.includes("kept-session") });
      default: {
        const name = url.pathname.slice(1);
        const type = TYPES[name.slice(name.lastIndexOf("."))];
        if (!FILES.has(name)) return send(404, {}, "The test site has no such page.");
        return send(200, { "content-type": `${type}; charset=utf-8` }, read(name));
      }
    }
  }

  const handle = (request, response) =>
    answer(request, response).catch((error) => {
      response.writeHead(error instanceof Refused ? 400 : 500, { "content-type": "text/plain" });
      response.end(error.message);
    });

  // `localhost` can lead to either loopback address, so each port is taken on both. A computer
  // without IPv6 has the first alone.
  async function listen(port, tls) {
    const make = () => (tls ? https.createServer({ key: certificate.key, cert: certificate.cert }, handle) : http.createServer(handle));
    const first = await bind(make(), "127.0.0.1", port);
    servers.push(first);
    const taken = first.address().port;
    try {
      servers.push(await bind(make(), "::1", taken));
    } catch (error) {
      if (!["EADDRNOTAVAIL", "EAFNOSUPPORT"].includes(error.code)) throw error;
    }
    return taken;
  }

  const close = () => {
    for (const server of servers) {
      server.close();
      server.closeAllConnections();
    }
  };
  let taken;
  try {
    taken = [await listen(ports[0]), await listen(ports[1]), await listen(ports[2], true), await listen(ports[3], true)];
  } catch (error) {
    close();
    throw error;
  }
  const [app, api, secureApp, secureApi] = taken;
  // The app, its API on another port, which is the same site, and the other site's API.
  const origins = {
    http: { app: `http://localhost:${app}`, port: `http://localhost:${api}`, other: `http://127.0.0.1:${api}` },
    https: { app: `https://localhost:${secureApp}`, port: `https://localhost:${secureApi}`, other: `https://127.0.0.1:${secureApi}` },
    lan: lan ?? null,
  };
  const hosts = new Set([origins.http, origins.https].flatMap((of) => Object.values(of)));

  /// The app's page, which does `cases` one after another by itself.
  const page = (scheme, run, cases = []) => {
    const url = new URL(origins[scheme].app);
    url.searchParams.set("run", run);
    if (cases.length > 0) url.searchParams.set("cases", cases.join());
    return url.href;
  };
  return { origins, certificate, page, record, result, close, results: (run) => of(run).results };
}

class Refused extends Error {}

const FILES = new Set(fs.readdirSync(fileURLToPath(PAGE)));
const read = (name) => fs.readFileSync(new URL(name, PAGE));

/// What is said of the cookies that came, which is well when each of `hoped` did.
function kinds(came, hoped) {
  return { ok: hoped.every((kind) => came.includes(kind)), said: came.join(", ") || "none" };
}

function signedIn(session, came) {
  if (!session) return { ok: false, said: "not signed in" };
  if (!came) return { ok: false, said: "signed in, but with none of the app's own cookies back" };
  return { ok: true, said: `signed in, with the app's ${came.replaceAll(",", ", ")} back` };
}

async function body(request) {
  const parts = [];
  for await (const part of request) parts.push(part);
  return Buffer.concat(parts).toString();
}

function bind(server, host, port) {
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen({ host, port, ipv6Only: host === "::1" }, () => resolve(server));
  });
}
