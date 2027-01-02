// Draws diagrams for draw.ts, away from the page: a long one would hold the page up, and some
// never end. It says once that it is ready, and then answers each diagram in turn. An error that
// it leaves uncaught reaches the page as the worker's own.
import type { Diagram } from "./draw";
import init, { render } from "./pkg/tern_mermaid.js";

self.onmessage = ({ data }: MessageEvent<Diagram>) => {
	postMessage(render(data.source, JSON.stringify(data.palette)) ?? null);
};

init().then(
	() => postMessage("ready"),
	(error) => {
		// Thrown in a promise, the page would not hear of it.
		setTimeout(() => {
			throw error;
		});
	},
);
