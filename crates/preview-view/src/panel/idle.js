// Run in tern's isolated world. No field value leaves the document.
// If the listener couldn't be installed, we can't rule out user edits.
if (globalThis.ternHasEdits?.() !== false) return "null";
// Also check for changes that didn't dispatch a trusted input event.
function edited(doc) {
  // A rich editor has no reliable default to compare against. Leave its
  // document alone, including editors in open shadow trees.
  if (doc.designMode === "on") return true;
  for (const element of doc.querySelectorAll("*")) {
    if (element.isContentEditable || (element.shadowRoot && edited(element.shadowRoot))) return true;
  }
  for (const field of doc.querySelectorAll("input, textarea, select")) {
    switch (field.type) {
      case "checkbox":
      case "radio":
        if (field.checked !== field.defaultChecked) return true;
        break;
      case "file":
        if (field.files.length) return true;
        break;
      case "select-multiple":
        if (Array.from(field.options).some(o => o.selected !== o.defaultSelected)) return true;
        break;
      case "select-one": {
        const options = Array.from(field.options);
        let index = options.findLastIndex(o => o.defaultSelected);
        if (index < 0 && field.size <= 1) index = options.findIndex(o => !o.matches(":disabled"));
        if (field.selectedIndex !== index) return true;
        break;
      }
      case "color":
      case "range": {
        // The browser supplies a value even with no value attribute.
        const initial = field.ownerDocument.createElement("input");
        initial.type = field.type;
        initial.min = field.min;
        initial.max = field.max;
        initial.step = field.step;
        initial.value = field.defaultValue;
        if (field.value !== initial.value) return true;
        break;
      }
      default:
        if (field.validity.badInput || field.value !== field.defaultValue) return true;
    }
  }
  for (const frame of doc.querySelectorAll("iframe, frame")) {
    // The browser only exposes documents this page can read.
    if (frame.contentDocument && edited(frame.contentDocument)) return true;
  }
  return false;
}

return edited(document) ? "null" : JSON.stringify([scrollX, scrollY]);
