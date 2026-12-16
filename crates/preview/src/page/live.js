// The first call starts watching, in a world the page's own scripts cannot see.
window.__ternPage ??= (() => {
  const root = document.documentElement;
  let news = [];
  let wake = null;
  let height = 0;
  const say = (item) => {
    news.push(item);
    wake?.();
  };
  const measure = () => {
    // scrollHeight is never less than the web view's own height.
    const tall = root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height;
    const now = Math.max(1, Math.ceil(tall));
    if (now === height) return;
    height = now;
    say({ height: now });
  };
  const resized = new ResizeObserver(measure);
  resized.observe(root);
  const whole = () => {
    if (document.body) resized.observe(document.body);
    measure();
  };
  if (document.readyState === "complete") whole();
  else {
    addEventListener("DOMContentLoaded", whole);
    addEventListener("load", whole);
  }
  for (const type of ["click", "auxclick"]) {
    addEventListener(type, (event) => {
      // Only what the reader clicked: a script cannot make a trusted event.
      if (!event.isTrusted || event.defaultPrevented || event.button > 1) return;
      const link = event.composedPath().find((at) => at instanceof Element && at.matches("a[href], area[href]"));
      if (!link) return;
      let url;
      try {
        url = new URL(link.getAttribute("href"), document.baseURI);
      } catch {
        return;
      }
      if (url.href.split("#")[0] === location.href.split("#")[0]) return;
      event.preventDefault();
      say({ open: url.href });
    });
  }
  root.addEventListener("mouseenter", () => say({ over: true }));
  root.addEventListener("mouseleave", () => say({ over: false }));
  return async () => {
    if (!news.length) await new Promise((resolve) => (wake = resolve));
    wake = null;
    const told = news;
    news = [];
    return JSON.stringify({ ok: told });
  };
})();
return window.__ternPage();
