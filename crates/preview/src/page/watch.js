(() => {
  const MOST = 20;
  const LONGEST = 500;
  // The lines this script puts ahead of the page's own.
  const ahead = document.currentScript.textContent.split("\n").length - 1;
  const own = location.href;
  const said = [];
  let left = 0;
  const show = (value) => {
    try {
      if (typeof value === "string") return value;
      if (value instanceof Error) return String(value);
      return JSON.stringify(value) ?? String(value);
    } catch {
      try {
        return String(value);
      } catch {
        return "[object]";
      }
    }
  };
  const say = (level, ...parts) => {
    if (said.length >= MOST) {
      left += 1;
      return;
    }
    let text = parts.map(show).join(" ").replaceAll(own, "page.html");
    if (text.length > LONGEST) text = `${text.slice(0, LONGEST)}…`;
    // Half an emoji is no text the answer could carry.
    said.push({ level, text: text.toWellFormed?.() ?? text.replace(/[\ud800-\udfff]/g, "") });
  };
  const levels = { log: "log", debug: "log", dir: "log", table: "log", info: "info", warn: "warning", error: "error" };
  for (const [name, level] of Object.entries(levels)) {
    console[name] = (...parts) => say(level, ...parts);
  }
  console.assert = (holds, ...parts) => {
    if (!holds) say("error", "Assertion failed:", ...parts);
  };
  addEventListener(
    "error",
    (event) => {
      const at = event.target;
      if (at instanceof Element) say("error", `Could not load ${at.currentSrc || at.src || at.href || at.tagName}`);
      else {
        const line = event.filename === own ? ` (line ${event.lineno - ahead})` : "";
        say("error", `${event.error instanceof Error ? event.error : event.message}${line}`);
      }
    },
    true,
  );
  addEventListener("unhandledrejection", (event) => say("error", "Unhandled rejection:", event.reason));
  window.alert = () => {};
  window.confirm = () => false;
  window.prompt = () => null;
  window.requestAnimationFrame = (callback) => setTimeout(() => callback(performance.now()), 16);
  window.cancelAnimationFrame = (id) => clearTimeout(id);
  Object.defineProperty(window, "__ternSaid", {
    value: () => (left ? [...said, { level: "log", text: `${left} more messages were left out.` }] : [...said]),
  });
})();
