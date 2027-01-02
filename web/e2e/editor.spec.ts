import type { Page } from "@playwright/test";
import { expectAccessible } from "./accessible";
import { expect, test } from "./fake";

/*
 * The editor by itself (`gallery/editor.tsx`), under the policy of tern-server. `test` fails
 * where the page breaks it, so each of these looks out for that too.
 */

/** A phone as far as the page can tell: narrow, and pointed at with a finger. */
const phone = { viewport: { width: 390, height: 844 }, hasTouch: true };

const field = (page: Page) => page.getByRole("textbox", { name: "orchard.rs" });
const line = (page: Page, text: string | RegExp) =>
	page.locator(".cm-line", { hasText: text });

async function open(page: Page) {
	await page.goto("/gallery/editor.html");
	await page.getByRole("button", { name: "Open" }).click();
	await expect(page.locator(".text-syntax-keyword").first()).toBeVisible();
}
/** Opens a file of this text, and puts the caret at its end. */
async function openText(page: Page, text: string) {
	await page.goto("/gallery/editor.html");
	await page.waitForFunction(() => window.openFile);
	await page.evaluate((text) => window.openFile(text), text);
	await field(page).focus();
	await page.keyboard.press("ControlOrMeta+End");
}
/** What the page reads of the editor, where the user changed something. */
const read = (page: Page) => page.evaluate(() => window.file.read?.());
const write = (page: Page, text: string) =>
	page.evaluate((text) => window.file.write(text), text);

test("the editor and its language come only once a file shows", async ({
	page,
}) => {
	const files: string[] = [];
	page.on("request", (request) => files.push(request.url()));
	await page.goto("/gallery/editor.html", { waitUntil: "networkidle" });
	const editor = () =>
		files.filter((file) => /\/(?:code-editor|dist)-.*\.js$/.test(file));
	expect(editor()).toHaveLength(0);
	await page.getByRole("button", { name: "Open" }).click();
	await expect(page.locator(".text-syntax-keyword").first()).toBeVisible();
	// The editor, Rust and what parsers share, and none of the other languages.
	expect(editor()).toHaveLength(3);
});

test("an editor that does not load says so and can be tried again", async ({
	page,
}) => {
	await page.route(/\/code-editor-.*\.js$/, (route) => route.abort());
	await page.goto("/gallery/editor.html");
	await page.getByRole("button", { name: "Open" }).click();
	await expect(page.getByRole("alert")).toHaveText(
		"Couldn’t load this view. Try again, or reload this page.",
	);
	await page.unroute(/\/code-editor-.*\.js$/);
	await page.getByRole("button", { name: "Try again" }).click();
	await expect(field(page)).toBeVisible();
});

test("a file whose colors do not load can be read and edited", async ({
	page,
}) => {
	await page.route(/\/dist-.*\.js$/, (route) => route.abort());
	await page.goto("/gallery/editor.html");
	await page.getByRole("button", { name: "Open" }).click();
	await field(page).focus();
	await page.keyboard.type("x");
	expect(await read(page)).toMatch(/^x\/\/! How ripe/);
});

for (const colorScheme of ["light", "dark"] as const)
	for (const [width, size] of [
		["desktop", {}],
		["phone", phone],
	] as const)
		test.describe(`${colorScheme}, ${width}`, () => {
			test.use({ colorScheme, ...size });

			test("code has the theme's colors, and the page is accessible", async ({
				page,
			}) => {
				await open(page);
				for (const [text, token] of [
					["impl", "syntax-keyword"],
					["harvest", "syntax-function"],
					["40", "syntax-number"],
					["\\n", "syntax-string-escape"],
				]) {
					const color = await page.evaluate((token) => {
						const probe = document.body.appendChild(
							document.createElement("i"),
						);
						probe.style.color = `var(--color-${token})`;
						const { color } = getComputedStyle(probe);
						probe.remove();
						return color;
					}, token);
					await expect(
						page.locator(".cm-line span").getByText(text, { exact: true }),
					).toHaveCSS("color", color);
				}
				// The themes have these fainter than WCAG asks, on the desktop as here. Only the
				// theme can change that.
				const faint = [
					".cm-gutters",
					".text-syntax-comment",
					".text-syntax-punctuation",
				];
				await expectAccessible(page, ...faint);
				await page.getByRole("button", { name: "Read only" }).click();
				await expect(field(page)).toHaveAttribute("aria-readonly", "true");
				await expectAccessible(page, ...faint);
			});
		});

test("the page reads what the user typed, and undo takes it back", async ({
	page,
}) => {
	await openText(page, "one\ntwo");
	await page.keyboard.type(" 셋");
	expect(await read(page)).toBe("one\ntwo 셋");
	await page.keyboard.press("ControlOrMeta+z");
	expect(await read(page)).toBe("one\ntwo");
	// What the editor had can still be saved once it closed.
	await page.keyboard.type("!");
	await page.getByRole("button", { name: "Close" }).click();
	await expect(field(page)).toHaveCount(0);
	expect(await read(page)).toBe("one\ntwo!");
	expect(await page.evaluate(() => window.file.followed)).toBe(false);
});

test("a file keeps the ends of its lines", async ({ page }) => {
	await openText(page, "a\r\nb");
	await page.keyboard.press("Enter");
	await page.keyboard.type("c");
	expect(await read(page)).toBe("a\r\nb\r\nc");

	// Not all the same.
	await openText(page, "a\r\nb\nc\n");
	await page.keyboard.press("ControlOrMeta+Home");
	await page.keyboard.press("ArrowRight");
	await page.keyboard.type("x");
	await page.keyboard.press("Enter");
	expect(await read(page)).toBe("ax\n\r\nb\nc\n");

	// Another turned them into those of Windows meanwhile, and undo brings no old one back.
	await openText(page, "a\r\nb\nc");
	await page.keyboard.press("ControlOrMeta+a");
	await page.keyboard.press("Backspace");
	await write(page, "b\r\nc\r\n");
	await page.keyboard.press("ControlOrMeta+z");
	expect(await read(page)).not.toMatch(/(?<!\r)\n|\r(?!\n)/);
});

test("Tab goes in as far as the file does, and leaves after Escape", async ({
	page,
}) => {
	for (const step of ["\t", "    "]) {
		await openText(page, `{\n${step}a\n}\n`);
		await page.keyboard.press("Tab");
		expect(await read(page)).toBe(`{\n${step}a\n}\n${step}`);
	}
	await expect(field(page)).toHaveAccessibleName(
		"orchard.rs. Press Escape, then Tab to leave.",
	);
	// Also for someone who takes longer than the 2 seconds that CodeMirror has for it.
	await page.keyboard.press("Escape");
	await page.evaluate(() => {
		const now = Date.now;
		Date.now = () => now() + 60_000;
	});
	await page.keyboard.press("Shift+Tab");
	await expect(field(page)).not.toBeFocused();
	expect(await read(page)).toBe("{\n    a\n}\n    ");
});

test("a file that is only read takes no key, and scrolls and copies by the keyboard", async ({
	page,
}) => {
	const text = Array.from({ length: 500 }, (_, n) => `line ${n}`).join("\n");
	await openText(page, text);
	await page.getByRole("button", { name: "Read only" }).click();
	await expect(field(page)).toHaveAccessibleName("orchard.rs");
	// Safari goes past buttons.
	await expect(async () => {
		await page.keyboard.press("Tab");
		await expect(field(page)).toBeFocused({ timeout: 100 });
	}).toPass();
	await page.keyboard.type("x");
	expect(await read(page)).toBeUndefined();
	const top = () =>
		page.locator(".cm-scroller").evaluate(({ scrollTop }) => scrollTop);
	await page.locator(".cm-scroller").evaluate((scroller) => {
		scroller.scrollTop = 0;
	});
	await page.keyboard.press("PageDown");
	await expect.poll(top).toBeGreaterThan(100);
	// All of it, and not what is in sight alone.
	await page.keyboard.press("ControlOrMeta+a");
	const copied = await field(page).evaluate((field) => {
		const clipboardData = new DataTransfer();
		field.dispatchEvent(
			new ClipboardEvent("copy", {
				clipboardData,
				bubbles: true,
				cancelable: true,
			}),
		);
		return clipboardData.getData("text/plain");
	});
	expect(copied).toBe(text);
});

test("undo lasts while a file is only read for a time", async ({ page }) => {
	await openText(page, "one");
	await page.keyboard.type("!");
	const button = page.getByRole("button", { name: "Read only" });
	await button.click();
	await button.click();
	await field(page).focus();
	await page.keyboard.press("ControlOrMeta+z");
	expect(await read(page)).toBe("one");
});

test("what another writes shows, and leaves the caret and the undo of the user", async ({
	page,
}) => {
	await openText(page, "one\ntwo\nthree");
	await page.keyboard.press("ArrowUp");
	await page.keyboard.type("?");
	expect(await read(page)).toBe("one\ntwo?\nthree");
	const edits = await page.evaluate(() => window.file.edits);
	await write(page, "zero\none\ntwo?\nthree and four");
	await expect(line(page, "three and four")).toBeVisible();
	// The page knows it, as it has it from there.
	expect(await page.evaluate(() => window.file.edits)).toBe(edits);
	await page.keyboard.type("!");
	expect(await read(page)).toBe("zero\none\ntwo?!\nthree and four");
	for (let times = 0; times < 3; times++)
		await page.keyboard.press("ControlOrMeta+z");
	expect(await read(page)).toBe("zero\none\ntwo\nthree and four");
});

test("a long file that became another shows soon", async ({ page }) => {
	const text = (word: string) =>
		Array.from(
			{ length: 20_000 },
			(_, n) => `${word} ${(n * 7919) % 9973}`,
		).join("\n");
	await openText(page, text("apples"));
	const took = await page.evaluate((text) => {
		const start = performance.now();
		window.file.write(text);
		return performance.now() - start;
	}, text("pears and plums"));
	// Without the limit to how well the two are compared, this takes minutes.
	expect(took).toBeLessThan(10_000);
	await page.keyboard.type("!");
	expect(await read(page)).toBe(`${text("pears and plums")}!`);
});

test.describe("an input method", () => {
	test.skip(
		({ browserName }) => browserName !== "chromium",
		"Only Chromium can be told to compose",
	);

	/** Has the input method at work write `text` in the place of what it wrote before. */
	async function composer(page: Page) {
		const browser = await page.context().newCDPSession(page);
		await page.evaluate(() => {
			window.ended = 0;
			document.addEventListener("compositionend", () => window.ended++);
		});
		return {
			compose: (text: string) =>
				browser.send("Input.imeSetComposition", {
					text,
					selectionStart: text.length,
					selectionEnd: text.length,
				}),
			commit: (text: string) => browser.send("Input.insertText", { text }),
		};
	}

	test("a syllable goes on while another line changes", async ({ page }) => {
		await openText(page, "첫 줄\n");
		const { compose, commit } = await composer(page);
		await compose("ㅎ");
		await compose("하");
		await write(page, "새 줄\n첫 줄\n하");
		await expect(line(page, "새 줄")).toBeVisible();
		await compose("한");
		expect(await page.evaluate(() => window.ended)).toBe(0);
		await commit("한");
		await page.keyboard.type("글");
		expect(await read(page)).toBe("새 줄\n첫 줄\n한글");
	});

	test("a change of the same line waits for the syllable, and is not lost", async ({
		page,
	}) => {
		await openText(page, "a ");
		const { compose, commit } = await composer(page);
		await compose("하");
		await write(page, "b 하 c");
		await compose("한");
		expect(await page.evaluate(() => window.ended)).toBe(0);
		await expect(line(page, "a 한")).toBeVisible();
		// Who saves now writes both.
		expect(await read(page)).toBe("b 한 c");
		await commit("한");
		await expect(line(page, "b 한 c")).toBeVisible();
		expect(await read(page)).toBe("b 한 c");
	});
});

test.describe("on an iPhone", () => {
	test.skip(
		({ browserName }) => browserName !== "webkit",
		"Only WebKit can pass for Safari",
	);
	test.use({
		...phone,
		userAgent:
			"Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.6 Mobile/15E148 Safari/604.1",
	});

	// After a Korean syllable, Enter made two lines: one by CodeMirror, which had waited long
	// enough, and one by iOS.
	test("a key that iOS takes long for counts once", async ({ page }) => {
		await openText(page, "{\n    a");
		const press = (key: string, keyCode: number, inputType: string) =>
			field(page).evaluate(
				async (field, { key, keyCode, inputType }) => {
					const event = { key, keyCode, bubbles: true, cancelable: true };
					// What CodeMirror makes of it once it waited.
					const waited = new Promise((done) =>
						document.addEventListener(
							"keydown",
							(event) => "synthetic" in event && done(undefined),
							{ capture: true },
						),
					);
					field.dispatchEvent(new KeyboardEvent("keydown", event));
					await waited;
					return field.dispatchEvent(
						new InputEvent("beforeinput", { inputType, ...event }),
					);
				},
				{ key, keyCode, inputType },
			);
		// iOS would do it now, but for what the editor did in its place.
		expect(await press("Enter", 13, "insertLineBreak")).toBe(false);
		expect(await read(page)).toBe("{\n    a\n    ");
		// And this it does, as it may write a syllable anew.
		expect(await press("Backspace", 8, "deleteContentBackward")).toBe(true);
		expect(await read(page)).toBe("{\n    a\n    ");
	});
});

test.describe("on a phone", () => {
	test.use(phone);

	test("the caret stays in sight as the keyboard takes its room", async ({
		page,
	}) => {
		await openText(
			page,
			Array.from({ length: 100 }, (_, n) => `line ${n}`).join("\n"),
		);
		await expect(line(page, "line 99")).toBeInViewport();
		// Safari zooms into smaller text.
		await expect(field(page)).toHaveCSS("font-size", "16px");
		await page.setViewportSize({ width: 390, height: 400 });
		await expect(line(page, "line 99")).toBeInViewport();

		// Who scrolled away from it stays there.
		await page.locator(".cm-scroller").evaluate((scroller) => {
			scroller.scrollTop = 0;
		});
		await expect(line(page, /^line 1$/)).toBeInViewport();
		await page.setViewportSize({ width: 390, height: 360 });
		await page.evaluate(() => new Promise((done) => setTimeout(done, 200)));
		await expect(line(page, /^line 1$/)).toBeInViewport();
	});
});

declare global {
	interface Window {
		/** How many compositions ended. */
		ended: number;
	}
}
