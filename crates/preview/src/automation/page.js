// What tern runs in a page for an agent: reading it and finding its elements.
// It runs as a function's body, in a world of tern's own that the page's
// scripts cannot see, with `request` set. It answers JSON: `{ ok }`, or
// `{ error }` in words an agent can act on. Every web view runs the same.
const LIMIT = 20000;
const fail = (message) => {
  throw { tern: message };
};
// The elements the last snapshot named. A new page starts with none.
const refs = window.__ternRefs || (window.__ternRefs = { next: 1, elements: new Map() });

const squash = (text) => (text || "").replace(/\s+/g, " ").trim();
const cut = (text, length) => (text.length > length ? text.slice(0, length) + "…" : text);
const viewOf = (element) => element.ownerDocument.defaultView || window;

const shows = (element) => {
  if (!element.isConnected || element.getClientRects().length === 0) return false;
  const style = viewOf(element).getComputedStyle(element);
  return style.visibility !== "hidden" && style.display !== "none";
};

// The document and those of the frames from the same site, which are the ones
// a page lets another read.
const documents = (root = document) => {
  const found = [root];
  for (const frame of root.querySelectorAll("iframe, frame")) {
    let inner = null;
    try {
      inner = frame.contentDocument;
    } catch {
      // A frame from another site.
    }
    if (inner && inner.documentElement) found.push(...documents(inner));
  }
  return found;
};

const find = (locator) => {
  const at = locator.indexOf("=");
  const kind = at > 0 ? locator.slice(0, at) : "";
  if (kind === "aria-ref") {
    const element = refs.elements.get(locator.slice(at + 1).trim());
    if (!element || !element.isConnected) {
      fail(`${locator} is not on the page any more. Take a new preview_snapshot.`);
    }
    return [element];
  }
  if (kind === "text") {
    const wanted = squash(locator.slice(at + 1));
    if (!wanted) fail("Pass the text after text=.");
    const holds = (element) =>
      !["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE"].includes(element.tagName) &&
      squash(element.textContent).includes(wanted);
    const deepest = (element) => {
      const inside = Array.from(element.children).filter(holds);
      return inside.length > 0 ? inside.flatMap(deepest) : [element];
    };
    return documents().flatMap((page) => (page.body && holds(page.body) ? deepest(page.body) : []));
  }
  const selector = kind === "css" ? locator.slice(at + 1) : locator;
  try {
    return documents().flatMap((page) => Array.from(page.querySelectorAll(selector)));
  } catch {
    return fail(
      `${JSON.stringify(locator)} is not a locator. Pass aria-ref=<ref>, text=<text> or a CSS selector.`,
    );
  }
};

const TAGS = {
  A: "link", ARTICLE: "article", ASIDE: "complementary", BUTTON: "button", DIALOG: "dialog",
  FIELDSET: "group", FIGURE: "figure", FOOTER: "contentinfo", FORM: "form", H1: "heading",
  H2: "heading", H3: "heading", H4: "heading", H5: "heading", H6: "heading", HEADER: "banner",
  HR: "separator", IFRAME: "iframe", IMG: "img", LI: "listitem", MAIN: "main", NAV: "navigation",
  OL: "list", OPTION: "option", PROGRESS: "progressbar", SELECT: "combobox", SUMMARY: "button",
  TABLE: "table", TD: "cell", TEXTAREA: "textbox", TH: "columnheader", TR: "row", UL: "list",
  VIDEO: "video",
};
const INPUTS = {
  button: "button", checkbox: "checkbox", file: "button", image: "button", number: "spinbutton",
  radio: "radio", range: "slider", reset: "button", search: "searchbox", submit: "button",
};
// Roles named by what they hold, whose text is not repeated under them.
const NAMED = new Set([
  "button", "link", "heading", "option", "tab", "menuitem", "checkbox", "radio", "switch",
  "columnheader", "treeitem",
]);

const roleOf = (element) => {
  const own = squash(element.getAttribute("role")).split(" ")[0];
  if (own) return own === "none" || own === "presentation" ? "" : own;
  if (element.tagName === "INPUT") return INPUTS[element.type] || "textbox";
  if (element.tagName === "A" && !element.hasAttribute("href")) return "";
  if (element.isContentEditable && !element.parentElement?.isContentEditable) return "textbox";
  return TAGS[element.tagName] || "";
};

const nameOf = (element, role) => {
  const labelled = (element.getAttribute("aria-labelledby") || "")
    .split(/\s+/)
    .map((id) => id && element.ownerDocument.getElementById(id))
    .filter(Boolean)
    .map((label) => label.textContent)
    .join(" ");
  const labels = element.labels ? Array.from(element.labels, (label) => label.innerText).join(" ") : "";
  const pressed = ["submit", "reset", "button"].includes(element.type) && element.tagName === "INPUT";
  return cut(
    squash(
      labelled ||
        element.getAttribute("aria-label") ||
        labels ||
        element.getAttribute("alt") ||
        (pressed ? element.value || element.type : "") ||
        (NAMED.has(role) ? element.innerText || element.textContent : "") ||
        element.getAttribute("placeholder") ||
        element.getAttribute("title"),
    ),
    200,
  );
};

const stateOf = (element, role) => {
  const state = [];
  if (role === "heading") {
    state.push(`level=${element.getAttribute("aria-level") || element.tagName.slice(1)}`);
  }
  if (element.checked || element.getAttribute("aria-checked") === "true") state.push("checked");
  if (element.disabled || element.getAttribute("aria-disabled") === "true") state.push("disabled");
  if (element.getAttribute("aria-selected") === "true") state.push("selected");
  const expanded = element.getAttribute("aria-expanded");
  if (expanded !== null) state.push(expanded === "true" ? "expanded" : "collapsed");
  if (element.getRootNode().activeElement === element && element !== element.ownerDocument.body) {
    state.push("focused");
  }
  return state;
};

const valueOf = (element, role) => {
  if (element.tagName === "SELECT") {
    return Array.from(element.selectedOptions, (option) => squash(option.label)).join(", ");
  }
  if (!["textbox", "searchbox", "spinbutton", "slider", "combobox"].includes(role)) return "";
  // What was typed into a password field stays with the page.
  if (element.type === "password") return element.value ? "(hidden)" : "";
  return squash(element.value ?? element.innerText);
};

const snapshot = () => {
  refs.elements.clear();
  const lines = [];
  let length = 0;
  let full = false;
  const put = (depth, line) => {
    length += line.length + depth * 2 + 1;
    if (length > LIMIT) full = true;
    else lines.push("  ".repeat(depth) + line);
  };
  const walk = (node, depth) => {
    for (const child of node.childNodes) {
      if (full) return;
      if (child.nodeType === Node.TEXT_NODE) {
        const text = squash(child.data);
        if (text) put(depth, `- text: ${cut(text, 400)}`);
        continue;
      }
      if (child.nodeType !== Node.ELEMENT_NODE) continue;
      if (["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "HEAD"].includes(child.tagName)) continue;
      if (child.getAttribute("aria-hidden") === "true") continue;
      const contents = viewOf(child).getComputedStyle(child).display === "contents";
      if (!contents && !shows(child)) {
        // A child can show where its parent does not.
        if (viewOf(child).getComputedStyle(child).display !== "none") walk(child, depth);
        continue;
      }
      const role = roleOf(child);
      if (!role) {
        walk(child.shadowRoot || child, depth);
        continue;
      }
      const ref = `e${refs.next++}`;
      const name = nameOf(child, role);
      const value = cut(valueOf(child, role), 200);
      const marks = [...stateOf(child, role), `ref=${ref}`].map((mark) => `[${mark}]`).join(" ");
      put(depth, `- ${role}${name ? ` ${JSON.stringify(name)}` : ""} ${marks}${value ? `: ${value}` : ""}`);
      if (full) return;
      refs.elements.set(ref, child);
      if (child.tagName === "IFRAME") {
        let inner = null;
        try {
          inner = child.contentDocument;
        } catch {
          // A frame from another site.
        }
        if (inner?.body) walk(inner.body, depth + 1);
        else put(depth + 1, "- text: (a page from another site)");
      } else if (NAMED.has(role)) {
        // Its own text is its name; controls inside it still count.
        if (child.querySelector("a[href], button, input, select, textarea")) walk(child, depth + 1);
      } else if (!["SELECT", "TEXTAREA", "INPUT"].includes(child.tagName)) {
        walk(child.shadowRoot || child, depth + 1);
      }
    }
  };
  if (document.body) walk(document.body, 0);
  const text = (document.body?.innerText || "").trim();
  const omitted = [];
  if (text.length > LIMIT) omitted.push(`visibleText after ${LIMIT} characters`);
  if (full) omitted.push(`accessibilityTree after ${lines.length} lines`);
  return {
    url: location.href,
    title: document.title,
    loading: document.readyState !== "complete",
    visibleText: text.slice(0, LIMIT),
    accessibilityTree: lines.join("\n"),
    omitted,
  };
};

const matches = ({ locator, text, urlIncludes }) =>
  (!urlIncludes || location.href.includes(urlIncludes)) &&
  (!text || documents().some((page) => (page.body?.innerText || "").includes(text))) &&
  (!locator || find(locator).some(shows));

const OPERATIONS = {
  snapshot,
  matches,
  state: () => ({
    ready: document.readyState !== "loading",
    width: innerWidth,
    height: innerHeight,
  }),
};

try {
  return JSON.stringify({ ok: OPERATIONS[request.run](request) });
} catch (error) {
  return JSON.stringify({ error: (error && error.tern) || `The page could not do it: ${error}` });
}
