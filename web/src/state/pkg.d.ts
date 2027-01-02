// What scripts/build-web-state makes of crates/web/src/page.rs. It is described here so the
// client can be checked without a Rust build.
declare module "*/pkg/tern_web.js" {
	/** Loads and starts the module. */
	export default function init(): Promise<{ memory: WebAssembly.Memory }>;

	/** Gives a `wire$Words`. */
	export function words(korean: boolean): string;

	/** Every call takes `performance.now()` and `Date.now()` of its moment. */
	export class Desk {
		/** Takes a `wire$Opening`. */
		constructor(opening: string, now: number, time: number);
		/** Takes a `wire$Ask` and gives a `wire$Turn`. */
		apply(ask: string, now: number, time: number): string;
		/** Takes an item of `orchestration.subscribeShell` and gives a `wire$Turn`. */
		shell(item: string, now: number, time: number): string;
		/** Takes an event of `subscribeServerConfig` and gives a `wire$Turn`. */
		config(event: string, now: number, time: number): string;
		/** Takes what the server said to the `wire$Call` of this number, and gives a `wire$Turn`. */
		answer(number: number, said: string, now: number, time: number): string;
		/** Takes the `wire$Failure` of that call. */
		failed(number: number, failure: string, now: number, time: number): string;
		/** Takes an item of the stream of this number, one of `wire$Turn.streams`. */
		streamed(number: number, item: string, now: number, time: number): string;
		/** Takes that the server ended that stream. */
		ended(number: number, now: number, time: number): string;
		free(): void;
	}
}
