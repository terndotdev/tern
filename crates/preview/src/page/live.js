// The first call starts watching, in a world the page's own scripts cannot see.
window.__ternPage ??= (() => {
  const root = document.documentElement;
  let news = [];
  let wake = null;
  // The height last told, and the width the page was laid out at for it: a
  // web view lays its page out at a size of its own until the window places
  // it, and the frame takes only a height measured at its own width.
  let height = 0;
  let width = 0;
  // ResizeObserver runs only as a web view draws, which one out of sight or
  // in a window behind others does not, so the page is also measured on what
  // changes its layout without a size it observes, and on a timer.
  const AGAIN = 500;
  // A web view lays a page out before it draws the page's images, so a page
  // shown at once would show its images blank for a moment. One with images
  // shows once they are decoded and two frames are drawn, or after WAIT for
  // one that is slow or never comes, which is then drawn when it comes. One
  // without shows as it is measured.
  const WAIT = 500;
  let shown = false;
  let waiting = false;
  const say = (item) => {
    news.push(item);
    wake?.();
  };
  const measure = () => {
    if (waiting) return;
    if (!shown && document.images.length) {
      waitForImages();
      return;
    }
    // scrollHeight is never less than the web view's own height.
    const tall = root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height;
    const now = Math.max(1, Math.ceil(tall));
    if (now === height && innerWidth === width) return;
    height = now;
    width = innerWidth;
    shown = true;
    say({ height: { height, width } });
  };
  const waitForImages = () => {
    waiting = true;
    const decoded = Promise.allSettled([...document.images].map((image) => image.decode())).then(
      () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
    );
    const late = new Promise((done) => setTimeout(done, WAIT));
    Promise.race([decoded, late]).then(() => {
      waiting = false;
      shown = true;
      measure();
    });
  };
  const resized = new ResizeObserver(measure);
  resized.observe(root);
  let ready = false;
  const whole = () => {
    if (document.body) resized.observe(document.body);
    measure();
    if (!ready) say("ready");
    ready = true;
  };
  // Read whole already, though an image or a style sheet may still load.
  if (document.readyState === "complete" || performance.timing.domContentLoadedEventEnd) whole();
  else {
    addEventListener("DOMContentLoaded", whole);
    addEventListener("load", whole);
  }
  // A <details> opened, an image or a font come in, a transition ended.
  for (const type of ["toggle", "load", "transitionend", "animationend"]) {
    addEventListener(type, measure, { capture: true, passive: true });
  }
  document.fonts?.addEventListener("loadingdone", measure);
  setInterval(measure, AGAIN);
  // A page is measured before its scripts are done with it: a library still
  // comes from the web, then draws diagrams in place of their source, or a
  // chart grows to its values. The page has settled once it is loaded, nothing
  // in it changed for a while and no animation is left to end. One that never
  // keeps still has settled MOST after it loaded.
  const STILL = 200;
  // For one whose scripts load more, whose next file may be on its way, or that
  // draw on a canvas, which changes nothing that shows here.
  const LONGER = 1000;
  const MOST = 3000;
  let changed = performance.now();
  let loaded = 0;
  let files = 0;
  const changes = new MutationObserver(() => (changed = performance.now()));
  changes.observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
  const moves = () =>
    document
      .getAnimations()
      .some((at) => at.playState === "running" && at.effect?.getComputedTiming().endTime !== Infinity);
  const quiet = () => {
    if (!document.scripts.length) return 0;
    return files || document.querySelector("canvas") ? LONGER : STILL;
  };
  const settle = () => {
    const now = performance.now();
    const came = performance.getEntriesByType("resource").length;
    if (came !== files) changed = now;
    files = came;
    if (document.readyState !== "complete") return;
    loaded ||= now;
    if (now - loaded < MOST && (now - changed < quiet() || moves())) return;
    clearInterval(settling);
    changes.disconnect();
    // The height it settled at goes ahead.
    measure();
    say("settled");
  };
  const settling = setInterval(settle, 50);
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
  // Whether `at` scrolls the way a wheel turned by `y` scrolls it.
  const scrolls = (at, y) =>
    at instanceof Element &&
    at.scrollHeight > at.clientHeight &&
    (y > 0 ? at.scrollTop + at.clientHeight < at.scrollHeight - 1 : at.scrollTop > 0) &&
    /auto|scroll/.test(getComputedStyle(at).overflowY);
  // The page's own scripts hear the wheel after this, and may keep it from
  // hearing more, so what they did with it is read once they are done.
  const wheel = (event) => {
    const y = event.deltaY;
    if (!event.isTrusted || !y || Math.abs(event.deltaX) > Math.abs(y)) return;
    const inside = event.composedPath().some((at) => scrolls(at, y));
    setTimeout(() => say({ wheel: inside || event.defaultPrevented }));
  };
  addEventListener("wheel", wheel, { capture: true, passive: true });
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
