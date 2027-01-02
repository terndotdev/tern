import { StyleModule } from "style-mod";

/*
 * CodeMirror writes its styles with `style-mod`, as a `<style>` element where it is in the page
 * itself. tern-server's content security policy refuses that. In a shadow root the same package
 * uses a sheet of the CSSOM, which the policy leaves to scripts. An editor in a shadow root would
 * have none of the page's styles, so the page gets that kind of sheet instead: style-mod is shown
 * something like a shadow root, whose sheets are the page's own, and what it notes there is noted
 * at the page. It looks for that note first. The note is no public interface, so the package has
 * an exact version, and `e2e/editor.spec.ts` fails where a newer one has it otherwise.
 */

/** Has the styles of every editor on the page go through the CSSOM. */
export function styleWithinPolicy() {
	const stand = {
		ownerDocument: document,
		get adoptedStyleSheets() {
			return document.adoptedStyleSheets;
		},
		set adoptedStyleSheets(sheets) {
			document.adoptedStyleSheets = sheets;
		},
	};
	StyleModule.mount(stand as unknown as ShadowRoot, []);
	for (const note of Object.getOwnPropertySymbols(stand))
		Object.defineProperty(document, note, {
			value: Reflect.get(stand, note),
		});
}
