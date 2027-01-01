import type { Page } from "@playwright/test";
import { expectAccessible } from "./accessible";
import { expect, type FakeServer, test } from "./fake";

const sizes = {
	wide: { width: 1440, height: 900 },
	between: { width: 820, height: 1180 },
	phone: { width: 390, height: 844 },
};

const row = (page: Page) => page.getByRole("button", { name: "Second thread" });

for (const [name, viewport] of Object.entries(sizes)) {
	for (const colorScheme of ["light", "dark"] as const) {
		test.describe(`${name}, ${colorScheme}`, () => {
			test.use({ viewport, colorScheme });

			test("every screen is accessible", async ({ page, server }) => {
				await page.goto("/");
				await expect(page.getByLabel("Pairing code")).toBeVisible();
				await expectAccessible(page);
				await server.pairedBefore();
				await page.goto("/");
				await expect(row(page)).toBeVisible();
				await expectAccessible(page);
				await page.goto(`/threads/${server.thread}`);
				const more = page.getByRole("button", { name: "More" });
				await expect(more).toBeVisible();
				await expectAccessible(page);
				await more.click();
				await expect(page.getByRole("menu")).toBeVisible();
				await expectAccessible(page);
			});
		});
	}
}

test("the sidebar folds, and its width is kept", async ({ page, server }) => {
	await server.pairedBefore();
	await page.goto("/");
	const edge = page.getByRole("separator", { name: "Sidebar width" });
	await expect(edge).toHaveAttribute("aria-valuenow", "261");
	await edge.press("ArrowRight");
	await edge.press("ArrowRight");
	const { x = 0, y = 0 } = (await edge.boundingBox()) ?? {};
	await page.mouse.move(x + 4, y + 300);
	await page.mouse.down();
	await page.mouse.move(x + 104, y + 300);
	await page.mouse.up();
	const width = (await edge.getAttribute("aria-valuenow")) ?? "";
	expect(Number(width)).toBeCloseTo(393, -1);

	const toggle = page.getByRole("button", { name: "Toggle Sidebar" });
	await toggle.click();
	await expect(row(page)).toBeHidden();
	await page.reload();
	await expect(toggle).toHaveAttribute("aria-expanded", "false");
	await expect(row(page)).toBeHidden();
	await toggle.click();
	await expect(row(page)).toBeVisible();
	await expect(edge).toHaveAttribute("aria-valuenow", width);
});

test.describe("between", () => {
	test.use({ viewport: sizes.between });

	test("the sidebar opens over the thread and closes as one is picked", async ({
		page,
		server,
	}) => {
		await server.pairedBefore();
		await page.goto(`/threads/${server.thread}`);
		const toggle = page.getByRole("button", { name: "Toggle Sidebar" });
		await expect(row(page)).toBeHidden();
		await toggle.click();
		await expect(row(page)).toBeVisible();
		await page.keyboard.press("Escape");
		await expect(row(page)).toBeHidden();
		await toggle.click();
		await page.mouse.click(700, 600);
		await expect(row(page)).toBeHidden();
		await toggle.click();
		await row(page).click();
		await expect(
			page.getByRole("heading", { name: "Second thread", level: 1 }),
		).toBeVisible();
		await expect(row(page)).toBeHidden();
	});

	test("Escape closes the menu over the sidebar first, and then the sidebar", async ({
		page,
		server,
	}) => {
		await server.pairedBefore();
		await page.goto(`/threads/${server.thread}`);
		await page.getByRole("button", { name: "Toggle Sidebar" }).click();
		await page.getByRole("button", { name: "Application menu" }).click();
		const menu = page.getByRole("menu");
		await expect(menu).toBeVisible();
		await page.keyboard.press("Escape");
		await expect(menu).toBeHidden();
		await expect(row(page)).toBeVisible();
		await page.keyboard.press("Escape");
		await expect(row(page)).toBeHidden();
	});

	test("with no thread open the list is there, and Escape keeps it", async ({
		page,
		server,
	}) => {
		await server.pairedBefore();
		await page.goto("/");
		await expect(row(page)).toBeVisible();
		await page.keyboard.press("Escape");
		await expect(row(page)).toBeVisible();
	});
});

async function open(page: Page, server: FakeServer) {
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	await expect(
		page.getByRole("button", { name: "Approve", exact: true }),
	).toBeVisible();
}

test.describe("with text twice as large", () => {
	test.use({ viewport: sizes.phone });

	test("nothing is cut off or pushed out of the window", async ({
		page,
		server,
	}) => {
		await open(page, server);
		await page.evaluate(() => {
			document.documentElement.style.fontSize = "200%";
		});
		for (const name of ["Send", "All threads"])
			await expect(
				page.getByRole("button", { name, exact: true }),
			).toBeInViewport({
				ratio: 1,
			});
		const wider = await page.evaluate(() =>
			[
				...document.querySelectorAll(
					"body, .top-bar, .composer, .conversation-scroll",
				),
			]
				.filter((element) => element.scrollWidth > element.clientWidth)
				.map((element) => element.className),
		);
		expect(wider).toEqual([]);
	});
});

test.describe("over a phone's keyboard", () => {
	test.use({ viewport: sizes.phone });

	test("the bar and the composer stay in sight, and a page Safari moved goes back", async ({
		page,
		server,
	}) => {
		// No browser here has a keyboard on the screen, so this says what Safari's reports.
		await page.addInitScript(() => {
			const viewport = Object.assign(new EventTarget(), {
				scale: 1,
				height: innerHeight,
				offsetTop: 0,
			});
			Object.defineProperty(window, "visualViewport", { value: viewport });
			window.scrollTo = () => {
				viewport.offsetTop = 0;
			};
		});
		const keyboard = (height: number, offsetTop = 0) =>
			page.evaluate(
				(now) => {
					if (!visualViewport) return;
					Object.assign(visualViewport, now);
					visualViewport.dispatchEvent(new Event("resize"));
				},
				{ height, offsetTop },
			);
		await open(page, server);
		const bar = page.getByRole("banner");
		const composer = page.locator(".composer");
		const bottom = async () => {
			const { y = 0, height = 0 } = (await composer.boundingBox()) ?? {};
			return Math.round(y + height);
		};
		const atRest = await bottom();

		await keyboard(384, 98);
		await expect.poll(bottom).toBe(376);
		expect(await bar.boundingBox()).toMatchObject({ y: 0 });
		expect(await page.evaluate(() => visualViewport?.offsetTop)).toBe(0);

		// On its side there is room for one of the two.
		await keyboard(130);
		await expect(bar).toBeHidden();
		await expect(composer).toBeInViewport();

		await keyboard(sizes.phone.height);
		await expect(bar).toBeVisible();
		await expect.poll(bottom).toBe(atRest);
	});
});

test.describe("for who asks for less motion", () => {
	test.use({ reducedMotion: "reduce" } as never);

	test("nothing moves", async ({ page, server }) => {
		await open(page, server);
		expect(await page.evaluate(() => document.getAnimations().length)).toBe(0);
	});
});
