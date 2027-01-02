import type { Page } from "@playwright/test";
import { expectAccessible } from "./accessible";
import { expect, test } from "./fake";

/*
 * A diff by itself (`gallery/diff.tsx`), under the policy of tern-server. `test` fails where the
 * page breaks it, so each of these looks out for that too.
 */

const phone = { viewport: { width: 390, height: 844 }, hasTouch: true };
/** Where one line is under the other and none wraps, as in the desktop's panel. */
const narrow = { viewport: { width: 800, height: 700 } };

const view = (page: Page) => page.getByRole("region", { name: "orchard.rs" });
const row = (page: Page, text: string) =>
	page.getByRole("row").filter({ hasText: text });

async function open(page: Page) {
	await page.goto("/gallery/diff.html");
	await page.getByRole("button", { name: "Open" }).click();
	await expect(row(page, "return None")).toBeVisible();
}
const scrollable = (page: Page) =>
	view(page).evaluate((view) => view.scrollWidth > view.clientWidth);

test("what draws a diff comes only once one shows", async ({ page }) => {
	const files: string[] = [];
	page.on("request", (request) => files.push(request.url()));
	await page.goto("/gallery/diff.html", { waitUntil: "networkidle" });
	const table = () => files.filter((file) => /\/diff-table-.*\.js$/.test(file));
	expect(table()).toHaveLength(0);
	await page.getByRole("button", { name: "Open" }).click();
	await expect(row(page, "return None")).toBeVisible();
	expect(table()).toHaveLength(1);
});

for (const colorScheme of ["light", "dark"] as const)
	for (const [width, size] of [
		["two columns", {}],
		["one column", narrow],
		["phone", phone],
	] as const)
		test.describe(`${colorScheme}, ${width}`, () => {
			test.use({ colorScheme, ...size });

			test("a diff is accessible", async ({ page }) => {
				await open(page);
				await expectAccessible(page);
			});
		});

test("a wide window has both files beside each other", async ({ page }) => {
	await open(page);
	await expect(row(page, "-> u32 {").getByRole("cell")).toHaveText([
		"14",
		"-Removed",
		"    pub fn pick(&mut self, most: u32) -> u32 {",
		"14",
		"+Added",
		"    pub fn pick(&mut self, most: u32) -> Option<u32> {",
	]);
	await expect(page.getByRole("columnheader")).toHaveText([
		"Old line",
		"Change",
		"Code",
		"New line",
		"Change",
		"Code",
	]);
	expect(await scrollable(page)).toBe(false);
});

test("the other side of two columns is not copied", async ({ page }) => {
	await open(page);
	const copied = () => page.evaluate(() => getSelection()?.toString());
	for (const [side, from, to, other] of [
		["left", "let picked = self.apples;", "self.apples = 0", "< RIPE"],
		["right", "self.apples.min", "< RIPE", "self.apples = 0"],
	] as const) {
		const cells = page.locator(`[data-side=${side}]`);
		const start = await cells.filter({ hasText: from }).boundingBox();
		const end = await cells.filter({ hasText: to }).boundingBox();
		if (!start || !end) throw new Error("the lines are not there");
		await page.mouse.move(start.x + 2, start.y + 10);
		await page.mouse.down();
		await page.mouse.move(end.x + 300, end.y + 10, { steps: 5 });
		await page.mouse.up();
		expect(await copied()).toContain(from);
		expect(await copied()).not.toContain(other);
		// No number and no sign.
		expect(await copied()).not.toMatch(/^\s*(?:\d+|[-+])\s/m);
	}
});

test("all of a usual diff can be selected, also what is out of sight", async ({
	page,
}) => {
	await page.setViewportSize({ width: 800, height: 200 });
	await open(page);
	await view(page).focus();
	await page.keyboard.press("ControlOrMeta+a");
	const selected = await page.evaluate(() => getSelection()?.toString());
	expect(selected).toContain("No newline at end of file");
	await expect(page.getByText("No newline")).not.toBeInViewport();
});

test.describe("one column", () => {
	test.use(narrow);

	test("a screen reader hears what happened to a line", async ({ page }) => {
		await open(page);
		await expect(row(page, "return None").getByRole("cell")).toHaveText([
			"",
			"17",
			"+Added",
			"            return None;",
		]);
		await expect(row(page, "self.apples = 0").getByRole("cell")).toHaveText([
			"16",
			"",
			"-Removed",
			"        self.apples = 0;",
		]);
	});

	test("lines stay whole, and the keyboard scrolls to their end", async ({
		page,
	}) => {
		await open(page);
		expect(await scrollable(page)).toBe(true);
		// The whole line is in its cell, whose color reaches as far.
		const fits = await row(page, "until it is ripe")
			.getByRole("cell")
			.last()
			.evaluate((cell) => cell.scrollWidth <= cell.clientWidth);
		expect(fits).toBe(true);
		await view(page).focus();
		// Safari takes a moment to know that it scrolls.
		await expect
			.poll(async () => {
				await page.keyboard.press("ArrowRight");
				return view(page).evaluate(({ scrollLeft }) => scrollLeft);
			})
			.toBeGreaterThan(0);
	});

	test("the line on top stays there as the window grows", async ({ page }) => {
		await page.goto("/gallery/diff.html");
		await page.getByRole("button", { name: "Long" }).click();
		await expect(row(page, "same 0")).toBeVisible();
		const long = page.getByRole("region", { name: "long.txt" });
		await long.evaluate((view) => {
			view.scrollTop = view.scrollHeight / 2;
		});
		await expect(row(page, "same 5000")).toBeInViewport();
		// An agent goes on with the file, and the lines are read anew.
		await page.getByRole("button", { name: "Long" }).click();
		// Only what is in sight is on the page, and a screen reader knows how much there is.
		expect(await page.getByRole("row").count()).toBeLessThan(200);
		await expect(page.getByRole("table")).toHaveAttribute(
			"aria-rowcount",
			"30002",
		);
		for (const [width, headings] of [
			[1440, 6],
			[800, 4],
		]) {
			await page.setViewportSize({ width, height: 700 });
			await expect(page.getByRole("columnheader")).toHaveCount(headings);
			await expect(row(page, "same 5000")).toBeInViewport();
		}
	});
});

test.describe("on a phone", () => {
	test.use(phone);

	test("lines wrap, so nothing scrolls sideways", async ({ page }) => {
		await open(page);
		await expect(row(page, "until it is ripe")).toBeVisible();
		expect(await scrollable(page)).toBe(false);
	});
});
