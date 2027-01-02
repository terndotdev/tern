/** The theme's colors a diagram is drawn in, as `#rrggbb` or `#rrggbbaa`. */
export type Palette = {
	/** Whether the theme is dark. */
	dark: boolean;
	text: string;
	/** Lines between shapes and the quieter text. */
	line: string;
	/** Behind the diagram. */
	background: string;
	/** The shapes' fill. */
	fill: string;
	/** The shapes' and groups' borders. */
	border: string;
	/** Behind a group, and behind a note. */
	group: string;
	/** What tells the parts of a chart from each other. */
	parts: [string, string, string, string, string, string];
	/** What stands out, as a task being worked on. */
	info: string;
	/** What is critical. */
	danger: string;
	/** What needs attention. */
	warning: string;
};

/** What the worker takes, and answers with an SVG or null. */
export type Diagram = { source: string; palette: Palette };

/** How long the renderer may take for one diagram, in milliseconds. Most take under 50. */
const drawingLasts = 10_000;
/** How long the module may take to load. Slow 4G takes 6 s, and a stalled request never ends. */
const loadingLasts = 60_000;

/** Where the diagrams are drawn. There is none before the first, nor after one that failed. */
let worker: Worker | undefined;
/** Ends with the diagram asked for last, as the worker draws one at a time. */
let last: Promise<unknown> = Promise.resolve();

/**
 * The SVG that the Mermaid diagram `source` draws in the colors of `palette`, on their
 * background, or null when it is not drawn and shows as its code: it is not Mermaid, it is
 * longer than 64 KB, or the renderer fails on it or takes too long. tern-mermaid
 * (`crates/mermaid`) draws it, as on the desktop.
 *
 * The first diagram loads the module, which is larger than the rest of the client. The promise
 * rejects when that fails or takes too long, as without a connection, and the next diagram
 * tries again.
 *
 * The source can come from anyone. Show the SVG as a picture, never as a part of the page.
 */
export function drawDiagram(
	source: string,
	palette: Palette,
): Promise<string | null> {
	const drawing = last.then(() => draw({ source, palette }));
	last = drawing.catch(() => {});
	return drawing;
}

async function draw(diagram: Diagram): Promise<string | null> {
	worker ??= await start();
	try {
		const drawn = answer<string | null>(worker, drawingLasts);
		worker.postMessage(diagram);
		return await drawn;
	} catch (error) {
		// It may still be at it, and what the module holds after a failure is not to be trusted.
		worker.terminate();
		worker = undefined;
		console.error("A Mermaid diagram was not drawn:", error);
		return null;
	}
}

/** A worker that has loaded the module. */
async function start() {
	const starting = new Worker(new URL("./mermaid-worker.ts", import.meta.url), {
		type: "module",
	});
	try {
		await answer(starting, loadingLasts);
		return starting;
	} catch (error) {
		starting.terminate();
		throw error;
	}
}

/**
 * What `worker` says next. It rejects on an error that the worker did not catch, and when
 * nothing came for so many milliseconds.
 */
function answer<T>(worker: Worker, lasts: number) {
	return new Promise<T>((resolve, reject) => {
		const late = setTimeout(
			() => reject(new Error(`It took over ${lasts / 1000} s`)),
			lasts,
		);
		worker.onmessage = ({ data }) => {
			clearTimeout(late);
			resolve(data);
		};
		worker.onerror = ({ message }) => {
			clearTimeout(late);
			reject(new Error(message || "The worker did not load"));
		};
	});
}
