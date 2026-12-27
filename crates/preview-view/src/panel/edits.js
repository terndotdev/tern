// A controlled field can mirror every keystroke into its default value.
// Remember the edit in tern's isolated world, without storing field contents
// or keeping detached controls alive. Revisiting a cached page keeps its edits.
if (globalThis.ternHasEdits) return "";
const edits = new WeakMap();
let pending = 0;
const watched = new WeakSet();
function watch(doc) {
  if (!doc || watched.has(doc)) return;
  watched.add(doc);
  doc.addEventListener("input", event => {
    if (!event.isTrusted) return;
    // An input in an open shadow root is retargeted to its host.
    const owner = event.composedPath()[0].form || doc;
    if (!edits.has(owner)) pending++;
    edits.set(owner, {});
  }, true);
  doc.addEventListener("reset", event => {
    if (!event.isTrusted) return;
    const form = event.target;
    const edit = edits.get(form);
    if (!edit) return;
    // Let the page cancel the reset. A later edit must survive it too.
    setTimeout(() => {
      if (!event.defaultPrevented && edits.get(form) === edit) {
        edits.delete(form);
        pending--;
      }
    }, 0);
  }, true);
  doc.addEventListener("load", event => {
    if (event.target.matches?.("iframe, frame")) watch(event.target.contentDocument);
  }, true);
  for (const frame of doc.querySelectorAll("iframe, frame")) watch(frame.contentDocument);
}
watch(document);
globalThis.ternHasEdits = () => pending > 0;
return "";
