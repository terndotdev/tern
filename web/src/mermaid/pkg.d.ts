// What scripts/build-web-mermaid makes of crates/mermaid/src/page.rs. It is described here so
// the client can be checked without a Rust build.
declare module "*/pkg/tern_mermaid.js" {
	/** Loads and starts the module. */
	export default function init(): Promise<unknown>;

	/** Takes a `Palette` as JSON. Where the renderer fails it throws, and is of no more use. */
	export function render(source: string, palette: string): string | undefined;
}
