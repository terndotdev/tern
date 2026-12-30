// What the test site tries, in the order it is tried and listed. The page (`page/steps.mjs`) does
// each case that has no `by`, and `scripts/measure-sign-ins.mjs` presses, waits and writes the
// table from the same list.
//
// - `press`: a browser wants a press first, so opening the page does not start it.
// - `asks`: it can put a question of the system's in front of the person, or reach their clipboard.
// - `once`: it does not depend on HTTPS, so it is tried on http://localhost alone.
// - `https`: it means something only on an HTTPS page.
// - `by: "browser"`: it needs the tab closed or the browser started again, which no page can do.
// - `needs`: the case that leaves what this one looks for, without which it would only seem to fail.
export const CASES = [
  { group: "CORS", id: "cors-port", title: "An API on another port of `localhost`" },
  { group: "CORS", id: "cors-loopback", title: "An API on `127.0.0.1`" },
  { group: "CORS", id: "cors-lan", title: "An API on an address of the local network", once: true },
  { group: "CORS", id: "cors-mixed", title: "An API on `http://localhost`, from an HTTPS page", https: true },
  { group: "CORS", id: "cors-preflight", title: "A request that needs a preflight" },
  { group: "CORS", id: "cors-credentials", title: "A request with `credentials: \"include\"`" },
  { group: "CORS", id: "cors-closed", title: "An API that does not allow the page" },

  { group: "Cookies", id: "cookies-own", title: "Set and read by the page's own site" },
  { group: "Cookies", id: "cookies-port", title: "The same, read on another port of `localhost`", needs: "cookies-own" },
  { group: "Cookies", id: "cookies-visit", title: "Set and read by another site, open as the page" },
  { group: "Cookies", id: "cookies-fetch", title: "That site's, sent with a request to it", needs: "cookies-visit" },
  { group: "Cookies", id: "cookies-frame", title: "That site's, sent with an `<iframe>` of it", needs: "cookies-visit" },
  { group: "Cookies", id: "cookies-fetch-set", title: "Set by another site's answer to a request" },
  { group: "Cookies", id: "cookies-frame-set", title: "Set by another site in an `<iframe>`" },

  { group: "Sign-ins", id: "redirect", title: "By redirect" },
  { group: "Sign-ins", id: "redirect-post", title: "By redirect, with form POSTs" },
  { group: "Sign-ins", id: "message", title: "In a window that answers with `postMessage`", press: true },
  { group: "Sign-ins", id: "message-post", title: "The same, with form POSTs", press: true },
  { group: "Sign-ins", id: "close", title: "In a window that closes itself", press: true },
  { group: "Sign-ins", id: "close-post", title: "The same, with form POSTs", press: true },
  { group: "Sign-ins", id: "frame", title: "In an `<iframe>`", needs: "cookies-visit" },
  { group: "Sign-ins", id: "frame-post", title: "The same, with form POSTs", needs: "cookies-visit" },
  { group: "Sign-ins", id: "link", title: "A link with `target=\"_blank\"`", press: true, once: true },
  { group: "Sign-ins", id: "unasked", title: "A window nobody pressed for", once: true },

  { group: "Kept", id: "store", title: "Stored by the page" },
  { group: "Kept", id: "kept-reload", title: "There after a reload", needs: "store" },
  { group: "Kept", id: "kept-tab", title: "There after the tab was closed", by: "browser", needs: "store" },
  { group: "Kept", id: "kept-restart", title: "There after a restart", by: "browser", needs: "store" },

  { group: "Questions", id: "location", title: "Location", asks: true, once: true },
  { group: "Questions", id: "camera", title: "Camera", asks: true, once: true },
  { group: "Questions", id: "microphone", title: "Microphone", asks: true, once: true },
  { group: "Questions", id: "clipboard-write", title: "Writing the clipboard", press: true, asks: true, once: true },
  { group: "Questions", id: "clipboard-read", title: "Reading the clipboard", press: true, asks: true, once: true },
  { group: "Questions", id: "notifications", title: "Notifications", press: true, asks: true, once: true },
  { group: "Questions", id: "passkey-support", title: "Passkeys, as the page is told", once: true },
  { group: "Questions", id: "passkey", title: "Making a passkey", press: true, asks: true, once: true },
  { group: "Questions", id: "passkey-use", title: "Using the passkey just made", press: true, asks: true, once: true, needs: "passkey" },

  { group: "Names itself", id: "agent", title: "User agent", once: true },
];

/// `ids` and the cases they need.
export const withNeeds = (ids) => [...new Set(ids.flatMap((id) => [id, ...CASES.filter((it) => it.id === id && it.needs).map((it) => it.needs)]))];

/// Whether a page of `scheme` ("http" or "https") tries `it`.
export const triedOn = (it, scheme) => (scheme === "https" ? !it.once : !it.https);
