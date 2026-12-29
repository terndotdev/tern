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

// Acting. Each returns what it did, or throws `{ wait }` while the page is not
// ready for it, which the app asks again until the request's time is up.
const wait = (why) => {
  throw { wait: why };
};
const EDITS = ["TEXTAREA", "INPUT"];
const NOT_TYPED = ["button", "checkbox", "color", "file", "image", "radio", "range", "reset", "submit", "hidden"];
const FOCUSABLE =
  "a[href], area[href], button, input, select, textarea, summary, iframe, [tabindex], [contenteditable]";

const named = (element) => {
  const role = roleOf(element) || element.tagName.toLowerCase();
  const name = nameOf(element, role);
  return name ? `${role} ${JSON.stringify(cut(name, 60))}` : role;
};
const disabled = (element) =>
  element.matches(":disabled") || Boolean(element.closest("[aria-disabled=true]"));

// The one element `locator` names.
const one = (locator) => {
  const found = find(locator);
  const showing = found.filter(shows);
  if (showing.length > 1) {
    fail(`${locator} matches ${showing.length} elements. Pass an aria-ref from preview_snapshot.`);
  }
  if (showing.length === 0) wait(found.length ? `${locator} does not show.` : `${locator} is not on the page.`);
  return showing[0];
};

// The element at a point of a document, through shadow roots and frames of the
// same site, with the point in its own document.
const at = (page, x, y) => {
  let element = page.elementFromPoint(x, y);
  while (element) {
    const inside = element.shadowRoot?.elementFromPoint(x, y);
    if (inside && inside !== element) {
      element = inside;
      continue;
    }
    let inner = null;
    try {
      inner = element.contentDocument;
    } catch {
      // A frame from another site.
    }
    if (!inner) break;
    const box = element.getBoundingClientRect();
    return at(inner, x - box.left - element.clientLeft, y - box.top - element.clientTop);
  }
  return element && { element, x, y };
};

const holds = (outer, inner) => {
  for (let node = inner; node; node = node.parentNode || node.host) if (node === outer) return true;
  return false;
};

// Where a pointer reaches `element`: the middle of what shows of it.
const reach = (element) => {
  const view = viewOf(element);
  element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  const box = Array.from(element.getClientRects()).find((box) => box.width > 0 && box.height > 0);
  if (!box) return wait(`${named(element)} has no size.`);
  const middle = (low, high, size) => (Math.max(low, 0) + Math.min(high, size)) / 2;
  const x = middle(box.left, box.right, view.innerWidth);
  const y = middle(box.top, box.bottom, view.innerHeight);
  const hit = at(element.ownerDocument, x, y);
  const label = hit?.element.closest("label")?.control;
  if (!hit) return wait(`${named(element)} is out of view.`);
  if (!holds(element, hit.element) && !holds(hit.element, element) && label !== element) {
    return wait(`${named(hit.element)} covers ${named(element)}.`);
  }
  return holds(element, hit.element) ? hit : { element, x, y };
};

const pointed = (target) => {
  if (target.locator !== undefined) {
    const element = one(target.locator);
    if (disabled(element)) wait(`${named(element)} is disabled.`);
    return reach(element);
  }
  return (
    at(document, target.x, target.y) ||
    fail(`There is nothing at ${target.x}, ${target.y}. The page is ${innerWidth} by ${innerHeight}.`)
  );
};

const BUTTONS = { left: 0, middle: 1, right: 2 };
const pointer = ({ element, x, y }, type, more = {}) => {
  const view = viewOf(element);
  const bubbles = !/(enter|leave)$/.test(type);
  const init = {
    bubbles, cancelable: bubbles, composed: true, view, clientX: x, clientY: y,
    screenX: x, screenY: y, ...more,
  };
  if (!type.startsWith("pointer")) return element.dispatchEvent(new view.MouseEvent(type, init));
  return element.dispatchEvent(
    new view.PointerEvent(type, { pointerId: 1, pointerType: "mouse", isPrimary: true, ...init }),
  );
};

// Moves the pointer onto a place, off the one it was last on.
const move = (place) => {
  const last = refs.pointer;
  if (last !== place.element) {
    if (last?.isConnected) {
      const from = { ...place, element: last };
      for (const type of ["pointerout", "mouseout"]) pointer(from, type, { relatedTarget: place.element });
      for (let node = last; node && !holds(node, place.element); node = node.parentElement) {
        for (const type of ["pointerleave", "mouseleave"]) pointer({ ...place, element: node }, type);
      }
    }
    for (const type of ["pointerover", "mouseover"]) pointer(place, type, { relatedTarget: last || null });
    const entered = [];
    for (let node = place.element; node && !(last && holds(node, last)); node = node.parentElement) entered.unshift(node);
    for (const node of entered) {
      for (const type of ["pointerenter", "mouseenter"]) pointer({ ...place, element: node }, type);
    }
    refs.pointer = place.element;
  }
  for (const type of ["pointermove", "mousemove"]) pointer(place, type);
};

const focusAt = (element) => {
  const focusable = element.closest(FOCUSABLE) || element.closest("label")?.control;
  if (focusable) focusable.focus({ preventScroll: true });
  else element.ownerDocument.activeElement?.blur();
};

const click = ({ target, button, count }) => {
  const place = pointed(target);
  const { element } = place;
  move(place);
  for (let detail = 1; detail <= count; detail += 1) {
    const held = { button: BUTTONS[button], buttons: [1, 4, 2][BUTTONS[button]], detail };
    const up = { ...held, buttons: 0 };
    pointer(place, "pointerdown", held);
    if (pointer(place, "mousedown", held) && detail === 1) focusAt(element);
    pointer(place, "pointerup", up);
    pointer(place, "mouseup", up);
    if (!element.isConnected) break;
    if (button === "left") pointer(place, "click", up);
    else pointer(place, button === "right" ? "contextmenu" : "auxclick", up);
    if (button === "left" && detail === 2) pointer(place, "dblclick", up);
  }
};

const focused = () => {
  let element = document.activeElement;
  for (;;) {
    let inner = element?.shadowRoot?.activeElement;
    try {
      inner = inner || element?.contentDocument?.activeElement;
    } catch {
      // A frame from another site.
    }
    if (!inner) return element || document.body;
    element = inner;
  }
};

const editable = (element) =>
  element.isContentEditable ||
  (EDITS.includes(element.tagName) && !NOT_TYPED.includes(element.type));

const changed = (element) => {
  const { Event } = viewOf(element);
  element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
  element.dispatchEvent(new Event("change", { bubbles: true }));
};

// Sets a field past what the page put over its `value`, as a framework that
// follows the field does.
const setValue = (element, value) => {
  const type = viewOf(element)[element.tagName === "TEXTAREA" ? "HTMLTextAreaElement" : "HTMLInputElement"];
  Object.getOwnPropertyDescriptor(type.prototype, "value").set.call(element, value);
  changed(element);
};

// In a window a page opened, such as a sign-in's, only the person types a
// password. `request.inWindow` says that this is one.
const leavePassword = (element) => {
  // A field whose password is shown says so only here.
  const password = element.type === "password" || /\b(current|new)-password\b/.test(element.autocomplete || "");
  if (!request.inWindow || !password) return;
  fail("Only the user types a password in a window a page opened. Ask them to sign in there, then go on.");
};

const type = ({ locator, text, clear }) => {
  const element = locator === null ? focused() : one(locator);
  if (!editable(element)) {
    fail(
      locator === null
        ? "No text field has the focus. Pass a locator, or click the field first."
        : `${named(element)} does not take text.`,
    );
  }
  if (disabled(element) || element.readOnly) wait(`${named(element)} cannot be edited.`);
  leavePassword(element);
  const page = element.ownerDocument;
  const picked = ["date", "datetime-local", "month", "time", "week"].includes(element.type);
  if (picked && text) {
    // Tried on a field of no one's: a refused value would leave this one
    // invalid, and its form would not submit.
    const probe = page.createElement("input");
    probe.type = element.type;
    probe.value = text;
    if (!probe.value) fail(`${JSON.stringify(text)} is not a value of a ${element.type} field.`);
  }
  element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  const there = focused() === element;
  element.focus({ preventScroll: true });
  if (picked) {
    setValue(element, text);
    return;
  }
  if (clear) {
    if (element.select) element.select();
    else viewOf(element).getSelection().selectAllChildren(element);
    if (!text) page.execCommand("delete");
  } else if (!there) {
    // After what is there, as a click past its end.
    const selection = viewOf(element).getSelection();
    if (element.select) element.select();
    else selection.selectAllChildren(element);
    selection.collapseToEnd();
  }
  // As typed, so the page's own undo and its `beforeinput` see it.
  if (text && !page.execCommand("insertText", false, text)) {
    fail(`${named(element)} did not take the text.`);
  }
};

const select = ({ locator, values }) => {
  const element = one(locator);
  if (element.tagName !== "SELECT") {
    fail(`${named(element)} is not a <select>. Click it open, then click the option.`);
  }
  if (disabled(element)) wait(`${named(element)} is disabled.`);
  if (values.length > 1 && !element.multiple) fail(`${named(element)} takes one value.`);
  const options = Array.from(element.options);
  const chosen = values.map((value) => {
    const option =
      options.find((option) => option.value === value) ||
      options.find((option) => squash(option.label) === squash(value));
    if (!option) return wait(`${named(element)} has no option ${JSON.stringify(value)}.`);
    if (option.disabled) return wait(`The option ${JSON.stringify(value)} is disabled.`);
    return option;
  });
  element.focus({ preventScroll: true });
  if (element.multiple) for (const option of options) option.selected = chosen.includes(option);
  else element.selectedIndex = chosen.length ? chosen[0].index : -1;
  changed(element);
  return { selected: Array.from(element.selectedOptions, (option) => option.value) };
};

const drag = ({ source, target }) => {
  const onto = one(target);
  const from = reach(one(source));
  const held = { button: 0, buttons: 1 };
  move(from);
  pointer(from, "pointerdown", held);
  const pressed = pointer(from, "mousedown", held);
  // Scrolling to the target moves the source, which is held all the same.
  const to = reach(onto);
  const dragged = pressed && from.element.closest("[draggable=true], a[href], img");
  if (dragged) {
    const view = viewOf(dragged);
    const data = new view.DataTransfer();
    const send = (place, type) =>
      place.element.dispatchEvent(
        new view.DragEvent(type, {
          bubbles: true, cancelable: true, composed: true, view,
          clientX: place.x, clientY: place.y, dataTransfer: data,
        }),
      );
    if (send({ ...from, element: dragged }, "dragstart")) {
      send(to, "dragenter");
      const taken = !send(to, "dragover");
      if (taken) send(to, "drop");
      send({ ...to, element: dragged }, "dragend");
      if (!taken) fail(`${named(onto)} did not take what was dragged onto it.`);
      return;
    }
  }
  const STEPS = 5;
  for (let step = 1; step <= STEPS; step += 1) {
    const x = from.x + ((to.x - from.x) * step) / STEPS;
    const y = from.y + ((to.y - from.y) * step) / STEPS;
    const place = step === STEPS ? to : at(document, x, y) || to;
    for (const type of ["pointermove", "mousemove"]) pointer(place, type, held);
  }
  refs.pointer = to.element;
  pointer(to, "pointerup");
  pointer(to, "mouseup");
};

const upload = ({ locator, files }) => {
  const found = find(locator);
  // Pages hide the field behind a button of their own.
  const element = found.length === 1 ? found[0] : one(locator);
  if (element.tagName !== "INPUT" || element.type !== "file") fail(`${named(element)} is not an <input type=file>.`);
  if (disabled(element)) wait(`${named(element)} is disabled.`);
  if (files.length > 1 && !element.multiple) fail(`${named(element)} takes one file.`);
  const view = viewOf(element);
  const data = new view.DataTransfer();
  for (const { name, mime, data: content } of files) {
    const bytes = Uint8Array.from(atob(content), (char) => char.charCodeAt(0));
    data.items.add(new view.File([bytes], name, { type: mime }));
  }
  element.files = data.files;
  changed(element);
};

const scrollable = (element, x, y) => {
  for (let node = element; node; node = node.parentElement) {
    const style = viewOf(node).getComputedStyle(node);
    const moves = (overflow, inner, outer) => /auto|scroll|overlay/.test(overflow) && inner > outer;
    if (x && moves(style.overflowX, node.scrollWidth, node.clientWidth)) return node;
    if (y && moves(style.overflowY, node.scrollHeight, node.clientHeight)) return node;
  }
  const page = element.ownerDocument;
  return page.scrollingElement || page.documentElement;
};

const scroll = ({ locator, deltaX, deltaY }) => {
  const element = locator === null ? at(document, innerWidth / 2, innerHeight / 2)?.element : one(locator);
  scrollable(element || document.documentElement, deltaX, deltaY).scrollBy({
    left: deltaX, top: deltaY, behavior: "instant",
  });
};

// What a key does once the page let it through, as far as a script can do it.
const CARET = {
  ArrowLeft: ["backward", "character"], ArrowRight: ["forward", "character"],
  ArrowUp: ["backward", "line"], ArrowDown: ["forward", "line"],
  Home: ["backward", "lineboundary"], End: ["forward", "lineboundary"],
};
const keyDoes = (element, key, held) => {
  const page = element.ownerDocument;
  const view = viewOf(element);
  const writes = editable(element) && !element.readOnly && !disabled(element);
  const command = held.metaKey || held.ctrlKey;
  if (command) {
    if (key.toLowerCase() !== "a") return;
    if (element.select) element.select();
    else page.execCommand("selectAll");
    return;
  }
  if (key === "Tab") {
    const stops = Array.from(page.querySelectorAll(FOCUSABLE)).filter(
      (stop) => stop.tabIndex >= 0 && !disabled(stop) && shows(stop),
    );
    const next = stops.indexOf(element) + (held.shiftKey ? -1 : 1);
    (stops[next] || stops[held.shiftKey ? stops.length - 1 : 0])?.focus();
  } else if (key === "Enter") {
    if (element.tagName === "TEXTAREA" || element.isContentEditable) {
      if (writes) page.execCommand(element.tagName === "TEXTAREA" ? "insertLineBreak" : "insertParagraph");
    } else if (element.matches("a[href], button, summary, input[type=button], input[type=submit], input[type=reset]")) {
      element.click();
    } else if (element.form) {
      const submit = Array.from(element.form.elements).find(
        (field) => field.type === "submit" || field.type === "image",
      );
      if (submit) submit.click();
      else element.form.requestSubmit();
    }
  } else if (key === "Backspace" || key === "Delete") {
    if (writes) page.execCommand(key === "Delete" ? "forwardDelete" : "delete");
  } else if (key === "Escape") {
    const dialog = element.closest("dialog[open]") || page.querySelector("dialog[open]");
    if (dialog?.matches(":modal") && dialog.dispatchEvent(new view.Event("cancel", { cancelable: true }))) dialog.close();
  } else if (CARET[key] && editable(element)) {
    const [way, by] = CARET[key];
    view.getSelection().modify(held.shiftKey ? "extend" : "move", way, by);
  } else if (element.tagName === "SELECT" && (key === "ArrowDown" || key === "ArrowUp")) {
    const next = element.selectedIndex + (key === "ArrowDown" ? 1 : -1);
    if (element.options[next]) {
      element.selectedIndex = next;
      changed(element);
    }
  } else if (element.type === "range" && CARET[key]) {
    if (key === "ArrowRight" || key === "ArrowUp") element.stepUp();
    else element.stepDown();
    changed(element);
  } else if (element.type === "radio" && key.startsWith("Arrow")) {
    const group = Array.from((element.form || page).querySelectorAll("input[type=radio]")).filter(
      (radio) => radio.name === element.name && !disabled(radio),
    );
    const step = key === "ArrowRight" || key === "ArrowDown" ? 1 : -1;
    const next = group[(group.indexOf(element) + step + group.length) % group.length];
    next.focus();
    next.click();
  } else if (key === " " && element.matches("button, summary, input:not([type]), input") && !editable(element)) {
    element.click();
  } else if (writes && Array.from(key).length === 1) {
    page.execCommand("insertText", false, key);
  } else {
    const most = view.innerHeight * 0.9;
    const top = { ArrowDown: 40, ArrowUp: -40, PageDown: most, PageUp: -most, " ": held.shiftKey ? -most : most, End: 1e7, Home: -1e7 }[key];
    const left = { ArrowRight: 40, ArrowLeft: -40 }[key];
    if (top || left) scrollable(element, left, top).scrollBy({ top: top || 0, left: left || 0, behavior: "instant" });
  }
};

const KEYS = { Space: " ", Esc: "Escape", Return: "Enter", Left: "ArrowLeft", Right: "ArrowRight", Up: "ArrowUp", Down: "ArrowDown" };
const CODES = { Enter: 13, Tab: 9, Escape: 27, Backspace: 8, Delete: 46, " ": 32, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Home: 36, End: 35, PageUp: 33, PageDown: 34 };
const press = ({ key: asked, modifiers }) => {
  let key = KEYS[asked] || asked;
  const single = Array.from(key).length === 1;
  if (!single && !/^[A-Z][A-Za-z0-9]+$/.test(key)) fail(`${JSON.stringify(asked)} is not one key. Use type for text.`);
  if (single && modifiers.includes("Shift")) key = key.toUpperCase();
  const element = focused();
  if (single) leavePassword(element);
  const { KeyboardEvent } = viewOf(element);
  const held = {
    altKey: modifiers.includes("Alt"), ctrlKey: modifiers.includes("Control"),
    metaKey: modifiers.includes("Meta"), shiftKey: modifiers.includes("Shift"),
  };
  const upper = key.toUpperCase();
  const code = /^[A-Z]$/.test(upper) ? `Key${upper}` : /^[0-9]$/.test(key) ? `Digit${key}` : key === " " ? "Space" : single ? "" : key;
  const keyCode = CODES[key] || (/^[A-Z0-9]$/.test(upper) ? upper.charCodeAt(0) : 0);
  const send = (on, type) =>
    on.dispatchEvent(
      new KeyboardEvent(type, { key, code, keyCode, which: keyCode, bubbles: true, cancelable: true, composed: true, ...held }),
    );
  if (send(element, "keydown")) {
    const writes = (single || key === "Enter") && !held.metaKey && !held.ctrlKey;
    if (!writes || send(element, "keypress")) keyDoes(focused(), key, held);
  }
  send(focused(), "keyup");
};

const ACTIONS = {
  click, drag, press, scroll, select, type, upload,
  hover: ({ target }) => move(pointed(target)),
};

const OPERATIONS = {
  snapshot,
  matches,
  act: ({ action }) => {
    try {
      return { done: ACTIONS[action.action](action) || {} };
    } catch (error) {
      if (error?.wait) return { wait: error.wait };
      throw error;
    }
  },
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
