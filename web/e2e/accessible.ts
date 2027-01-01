import { AxeBuilder } from "@axe-core/playwright";
import { expect, type Page } from "@playwright/test";

/** Nothing of WCAG A and AA that axe can tell is broken. */
export async function expectAccessible(page: Page, ...leaveOut: string[]) {
	let axe = new AxeBuilder({ page })
		.withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
		// In Safari, Base UI keeps the focus in with hidden buttons that have no name of their
		// own. They pass the focus on at once, so nobody lands on one.
		.exclude("[data-base-ui-focus-guard]");
	for (const selector of leaveOut) axe = axe.exclude(selector);
	const { violations, passes } = await axe.analyze();
	// axe passes over what it takes for hidden, so a page it cannot see has no violation either.
	const read = passes.find(({ id }) => id === "color-contrast")?.nodes ?? [];
	expect(read.length, "words axe could read").toBeGreaterThan(0);
	expect(
		violations.map(({ id, nodes }) => [id, nodes.map(({ html }) => html)]),
	).toEqual([]);
}
