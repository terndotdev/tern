// How the page is laid out as it is drawn now, in CSS pixels. Asked for just
// before a still, it says what the still can hold: nothing past the web view.
const root = document.documentElement;
const view = window.visualViewport;
// scrollHeight is never less than the web view's own height, as in live.js.
const tall = root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height;
return JSON.stringify({
  ok: {
    width: view ? view.width : innerWidth,
    height: view ? view.height : innerHeight,
    page: Math.max(1, Math.ceil(tall)),
    drawn: [...document.images].every((image) => image.complete),
  },
});
