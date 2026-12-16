const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
if (typeof window.__ternSaid !== "function") {
  return JSON.stringify({ error: "The page did not load." });
}
// A font that never comes is no reason to wait for ever.
await Promise.race([document.fonts.ready, pause(3000)]);
await pause(100);
// What moves in is seen where it ends. One that never ends throws.
for (const animation of document.getAnimations()) {
  try {
    animation.finish();
  } catch {}
}
const root = document.documentElement;
// scrollHeight is never less than the web view's own height.
const height = root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height;
return JSON.stringify({ ok: { height: Math.max(1, Math.ceil(height)), consoleMessages: window.__ternSaid() } });
