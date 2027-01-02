import type { Page } from "@playwright/test";
import { expectAccessible } from "./accessible";
import { expect, test } from "./fake";

/*
 * The terminal by itself (`gallery/terminal.tsx`), under the policy of tern-server. `test` fails
 * where the page breaks it, in light and in dark, so each of these looks out for that too.
 */

/** A phone as far as the page can tell: narrow, and pointed at with a finger. */
const phone = { viewport: { width: 390, height: 844 }, hasTouch: true };

const rows = (page: Page) => page.locator(".xterm-rows > div");
const field = (page: Page) => page.getByRole("textbox", { name: "Terminal 1" });

async function open(page: Page) {
	await page.goto("/gallery/terminal.html");
	await page.getByRole("button", { name: "Open" }).click();
	await page.waitForFunction(() => window.shell.screen);
}
const write = (page: Page, data: string) =>
	page.evaluate((data) => window.shell.screen?.write(data), data);
/** What the user typed since this was last asked. */
const typed = (page: Page) =>
	page.evaluate(() => {
		const { typed } = window.shell;
		window.shell.typed = "";
		return typed;
	});
/** What a color of the theme is on the page now. */
const token = (page: Page, name: string) =>
	page.evaluate((name) => {
		const probe = document.body.appendChild(document.createElement("i"));
		probe.style.color = `var(--color-${name})`;
		const { color } = getComputedStyle(probe);
		probe.remove();
		return color;
	}, name);

/** Something of all that a shell shows. */
const screenful = [
	"\x1b[32mopfic@harbor\x1b[0m:\x1b[34m~/orchard\x1b[0m$ cargo test\r\n",
	"\x1b[1;32m   Compiling\x1b[0m orchard v0.3.0\r\n",
	"\x1b[1;33mwarning\x1b[0m: unused variable: `한글`, `漢字`\r\n",
	"test apples::ripe ... \x1b[32mok\x1b[0m\r\n",
	"test pears::ripe ... \x1b[31mFAILED\x1b[0m\r\n",
	"\x1b[38;2;255;100;0mtrue color\x1b[0m \x1b[38;5;99m256 colors\x1b[0m \x1b[7minverse\x1b[0m \x1b[3;4mitalic\x1b[0m\r\n",
	...Array.from(
		{ length: 16 },
		(_, color) => `\x1b[${color < 8 ? 40 + color : 92 + color}m  `,
	),
	"\x1b[0m\r\n$ ",
].join("");

test("the emulator comes only once a terminal shows", async ({ page }) => {
	const files: string[] = [];
	page.on("request", (request) => files.push(request.url()));
	await page.goto("/gallery/terminal.html", { waitUntil: "networkidle" });
	const emulator = () =>
		files.filter((file) => /\/emulator-.*\.js$/.test(file));
	expect(emulator()).toHaveLength(0);
	await page.getByRole("button", { name: "Open" }).click();
	await page.waitForFunction(() => window.shell.screen);
	expect(emulator()).toHaveLength(1);
});

test("an emulator that does not load says so and can be tried again", async ({
	page,
}) => {
	await page.route(/\/emulator-.*\.js$/, (route) => route.abort());
	await page.goto("/gallery/terminal.html");
	await page.getByRole("button", { name: "Open" }).click();
	await expect(page.getByRole("alert")).toHaveText(
		"Couldn’t load the terminal. Try again, or reload this page.",
	);
	await page.unroute(/\/emulator-.*\.js$/);
	await page.getByRole("button", { name: "Try again" }).click();
	await page.waitForFunction(() => window.shell.screen);
	await expect(page.getByRole("alert")).toBeHidden();
});

for (const colorScheme of ["light", "dark"] as const) {
	for (const [size, options] of [
		["desktop", {}],
		["phone", phone],
	] as const) {
		test.describe(`${colorScheme}, ${size}`, () => {
			test.use({ colorScheme, ...options });

			test("output has the theme's colors, and the page is accessible", async ({
				page,
			}) => {
				await open(page);
				await write(page, screenful);
				const failed = rows(page).getByText("FAILED");
				await expect(failed).toHaveCSS(
					"color",
					await token(page, "terminal-red"),
				);
				await expect(rows(page).getByText("true color")).toHaveCSS(
					"color",
					"rgb(255, 100, 0)",
				);
				await expect(rows(page).getByText("italic")).toHaveCSS(
					"font-style",
					"italic",
				);
				await expect(page.locator(".xterm-rows")).toHaveCSS(
					"color",
					await token(page, "foreground"),
				);
				await expect(page.locator(".xterm-scrollable-element")).toHaveCSS(
					"background-color",
					await token(page, "background"),
				);
				await expectAccessible(page);
			});
		});
	}
}

test("its colors follow the system's", async ({ page }) => {
	await page.emulateMedia({ colorScheme: "light" });
	await open(page);
	await write(page, "\x1b[31mred");
	const red = rows(page).getByText("red");
	const light = await token(page, "terminal-red");
	await expect(red).toHaveCSS("color", light);
	await page.emulateMedia({ colorScheme: "dark" });
	const dark = await token(page, "terminal-red");
	expect(dark).not.toBe(light);
	await expect(red).toHaveCSS("color", dark);
});

test("a wide character takes two cells", async ({ page }) => {
	await open(page);
	await write(page, "한글|\r\nabcd|\r\n");
	const end = (row: number) =>
		rows(page)
			.nth(row)
			.evaluate((row) => {
				const range = document.createRange();
				range.selectNodeContents(row);
				return Math.round(range.getBoundingClientRect().width);
			});
	await expect(rows(page).nth(1)).toHaveText("abcd|");
	expect(Math.abs((await end(0)) - (await end(1)))).toBeLessThanOrEqual(1);
});

test("the rows have their height and room, also where it opened out of sight", async ({
	page,
}) => {
	const last = () => rows(page).last().boundingBox();
	await open(page);
	const row = (await last())?.height ?? 0;
	// 1.25 times 13 px, and fonts differ by a pixel.
	expect(Math.abs(row - 16)).toBeLessThanOrEqual(1);

	await page.goto("/gallery/terminal.html");
	await page.evaluate(() => {
		document.querySelector("main")?.style.setProperty("display", "none");
		document.querySelector("button")?.click();
	});
	await page.waitForFunction(() => document.querySelector(".xterm"));
	expect(await page.evaluate(() => window.shell.screen)).toBeUndefined();
	await page.evaluate(() =>
		document.querySelector("main")?.style.removeProperty("display"),
	);
	await page.waitForFunction(() => window.shell.screen);
	for (const height of [450, 455, 460]) {
		await page.setViewportSize({ width: 800, height });
		// What is left under the last row is less than another one.
		await expect
			.poll(async () => {
				const room = await page.getByRole("region").boundingBox();
				const end = await last();
				if (!room || !end || end.height !== row) return false;
				const left = room.y + room.height - (end.y + end.height);
				return left >= 0 && left < row;
			})
			.toBe(true);
	}
});

test("the shell hears what fits, and the smaller size of the PTY holds", async ({
	page,
}) => {
	await open(page);
	const sizes = () => page.evaluate(() => window.shell.sizes);
	const [first] = await sizes();
	expect(await rows(page).count()).toBe(first.rows);
	expect(first.cols).toBeGreaterThan(150);

	await page.setViewportSize({ width: 720, height: 450 });
	await expect.poll(async () => (await sizes()).length).toBeGreaterThan(1);
	const smaller = (await sizes()).at(-1);
	expect(smaller?.cols).toBeLessThan(first.cols / 1.9);
	expect(smaller?.rows).toBeLessThan(first.rows / 1.9);
	await expect(rows(page)).toHaveCount(smaller?.rows ?? 0);

	// Another viewer has it in a smaller window.
	await page.evaluate(() => window.shell.screen?.resize({ cols: 40, rows: 5 }));
	await expect(rows(page)).toHaveCount(5);
	await page.setViewportSize({ width: 1000, height: 600 });
	await expect
		.poll(async () => (await sizes()).at(-1)?.cols)
		.toBeGreaterThan(100);
	await expect(rows(page)).toHaveCount(5);
});

test("questions of a program are answered, but not those in the history", async ({
	page,
}) => {
	await open(page);
	await page.evaluate(() => {
		window.shell.screen?.write("before\x1b[6n");
		window.shell.screen?.replay("ab\x1b[6n");
		window.shell.screen?.write("cd\x1b[6n");
	});
	await expect
		.poll(() => page.evaluate(() => window.shell.replies))
		.toBe("\x1b[1;7R\x1b[1;5R");
	await expect(rows(page).first()).toHaveText(/^abcd/);
	expect(await typed(page)).toBe("");
	await page.evaluate(() => window.shell.screen?.clear());
	await expect(rows(page).first()).not.toContainText("abcd");
});

test("keys and pastes reach the shell as a terminal sends them", async ({
	page,
}) => {
	await open(page);
	await field(page).focus();
	await page.keyboard.type("Ls -a");
	await page.keyboard.press("Enter");
	await page.keyboard.press("Tab");
	await page.keyboard.press("Control+c");
	await page.keyboard.press("ArrowUp");
	await page.keyboard.press("Meta+ArrowLeft");
	await page.keyboard.press("Control+/");
	await page.keyboard.press("Control+Shift+^");
	expect(await typed(page)).toBe("Ls -a\r\t\x03\x1b[A\x01\x1f\x1e");

	const paste = (text: string) =>
		field(page).evaluate((field, text) => {
			const clipboardData = new DataTransfer();
			clipboardData.setData("text/plain", text);
			field.dispatchEvent(
				new ClipboardEvent("paste", {
					clipboardData,
					bubbles: true,
					cancelable: true,
				}),
			);
		}, text);
	await paste("one\ntwo");
	expect(await typed(page)).toBe("one\rtwo");
	await write(page, "\x1b[?2004h");
	// A program that reads pastes takes this for one, whatever is in it.
	await expect
		.poll(async () => {
			await paste("a\x1b[20\x1b[201~1~b");
			return typed(page);
		})
		.toBe("\x1b[200~ab\x1b[201~");
});

test("an accent waits for its letter, and the key after both is no part of it", async ({
	page,
}) => {
	await open(page);
	await field(page).evaluate((field: HTMLTextAreaElement) => {
		const press = (key: string, keyCode: number) => {
			const about = { key, keyCode, bubbles: true, cancelable: true };
			field.dispatchEvent(new KeyboardEvent("keydown", about));
			field.dispatchEvent(new KeyboardEvent("keyup", about));
		};
		press("Dead", 222);
		const about = { key: "é", keyCode: 69, bubbles: true };
		field.dispatchEvent(new KeyboardEvent("keydown", about));
		field.dispatchEvent(new InputEvent("beforeinput", { bubbles: true }));
		field.value += "é";
		field.dispatchEvent(new InputEvent("input", { bubbles: true }));
		field.dispatchEvent(new KeyboardEvent("keyup", about));
		press("ArrowLeft", 37);
	});
	expect(await typed(page)).toBe("é\x1b[D");
});

test("cutting what the menu was to copy deletes nothing in the shell", async ({
	page,
}) => {
	await open(page);
	await write(page, "hello");
	await rows(page).getByText("hello").waitFor();
	await page.locator(".xterm-screen").dblclick({ position: { x: 10, y: 8 } });
	await page
		.locator(".xterm-screen")
		.click({ button: "right", position: { x: 10, y: 8 } });
	await expect(field(page)).toHaveValue("hello");
	await field(page).evaluate((field: HTMLTextAreaElement) => {
		field.dispatchEvent(new InputEvent("beforeinput", { bubbles: true }));
		field.value = "";
		field.dispatchEvent(new InputEvent("input", { bubbles: true }));
	});
	expect(await typed(page)).toBe("");
});

test("a link of a program asks nothing and opens nothing", async ({ page }) => {
	await open(page);
	page.on("dialog", () => {
		throw new Error("it asked");
	});
	await write(page, "\x1b]8;;https://example.com\x07link\x1b]8;;\x07");
	await rows(page).getByText("link").waitFor();
	const at = { position: { x: 10, y: 8 } };
	await page.locator(".xterm-screen").hover(at);
	await page.locator(".xterm-screen").click(at);
	expect(page.context().pages()).toHaveLength(1);
});

test("Tab is the shell's, and Shift+F6 leaves", async ({ page }) => {
	await open(page);
	await field(page).focus();
	await page.keyboard.press("Tab");
	await expect(field(page)).toBeFocused();
	await page.keyboard.press("Shift+F6");
	await expect(page.getByText("Left Terminal 1.")).toBeFocused();
	expect(await typed(page)).toBe("\t");
});

test("closing it leaves nothing of it on the page", async ({ page }) => {
	await open(page);
	const sheets = () => page.evaluate(() => document.adoptedStyleSheets.length);
	expect(await sheets()).toBeGreaterThan(0);
	await page.getByRole("button", { name: "Close" }).click();
	await expect(rows(page)).toHaveCount(0);
	expect(await sheets()).toBe(0);
	expect(await page.evaluate(() => window.shell.screen)).toBeUndefined();
});

test("an input method types what it made, once", async ({
	page,
	browserName,
}) => {
	test.skip(browserName !== "chromium", "Only Chromium can be told to compose");
	await open(page);
	await field(page).focus();
	const browser = await page.context().newCDPSession(page);
	for (const text of ["ㅎ", "하", "한"])
		await browser.send("Input.imeSetComposition", {
			text,
			selectionStart: 1,
			selectionEnd: 1,
		});
	expect(await typed(page)).toBe("");
	await expect(page.locator(".composition-view")).toHaveText("한");
	await browser.send("Input.insertText", { text: "한" });
	await expect.poll(() => typed(page)).toBe("한");
	// The next syllable begins as the one before it ends.
	await field(page).evaluate((field: HTMLTextAreaElement) => {
		const compose = (name: string, data: string) =>
			field.dispatchEvent(new CompositionEvent(name, { data, bubbles: true }));
		compose("compositionstart", "");
		field.value = "한글";
		compose("compositionend", "글");
		compose("compositionstart", "");
	});
	await expect.poll(() => typed(page)).toBe("글");
	await field(page).evaluate((field: HTMLTextAreaElement) => {
		field.value = "한글은";
		const about = { inputType: "insertText", data: "은", bubbles: true };
		field.dispatchEvent(new InputEvent("input", { ...about, composed: true }));
	});
	expect(await typed(page)).toBe("");
	await field(page).dispatchEvent("compositionend", { data: "은" });
	await expect.poll(() => typed(page)).toBe("은");
	await page.keyboard.type("a");
	expect(await typed(page)).toBe("a");
	// An emoji from the system's picker comes without a key.
	await browser.send("Input.insertText", { text: "🍎" });
	expect(await typed(page)).toBe("🍎");
});

test.describe("on a phone", () => {
	test.use(phone);

	const key = (page: Page, name: string) =>
		page
			.getByRole("toolbar", { name: "Keys for the terminal" })
			.getByRole("button", { name, exact: true });

	test("the row has the keys its keyboard has not", async ({ page }) => {
		await open(page);
		await field(page).focus();
		for (const button of await page
			.getByRole("toolbar")
			.getByRole("button")
			.all()) {
			const box = await button.boundingBox();
			expect(box?.width).toBeGreaterThanOrEqual(44);
			expect(box?.height).toBeGreaterThanOrEqual(44);
		}
		await key(page, "Esc").tap();
		await key(page, "Tab").tap();
		await key(page, "Up arrow").tap();
		expect(await typed(page)).toBe("\x1b\t\x1b[A");
		// The keyboard of a phone goes where the focus does.
		await expect(field(page)).toBeFocused();

		await key(page, "Ctrl").tap();
		await expect(key(page, "Ctrl")).toHaveAttribute("aria-pressed", "true");
		await page.keyboard.type("cc");
		expect(await typed(page)).toBe("\x03c");
		await expect(key(page, "Ctrl")).toHaveAttribute("aria-pressed", "false");

		await key(page, "Ctrl").tap();
		await key(page, "Left arrow").tap();
		await key(page, "Left arrow").tap();
		expect(await typed(page)).toBe("\x1b[1;5D\x1b[D");
		await key(page, "Ctrl").tap();
		await key(page, "Ctrl").tap();
		await page.keyboard.type("c");
		expect(await typed(page)).toBe("c");
		// It is for one key, also where it makes nothing of that.
		await key(page, "Ctrl").tap();
		await page.keyboard.type("1c");
		expect(await typed(page)).toBe("1c");

		// A program such as vim has the arrows send something else.
		await write(page, "\x1b[?1h");
		await expect
			.poll(async () => {
				await key(page, "Down arrow").tap();
				return typed(page);
			})
			.toBe("\x1bOB");
	});

	test("a tap brings up the keyboard, and a key ends the word it was at", async ({
		page,
	}) => {
		await open(page);
		await write(page, "\x1b[?1004h");
		await page.locator(".xterm-screen").tap();
		await expect(field(page)).toBeFocused();
		// A program that asked hears that it has the focus.
		const replies = () => page.evaluate(() => window.shell.replies);
		await expect.poll(replies).toContain("\x1b[I");
		const heard = await replies();
		await put(page, "호");
		await key(page, "Left arrow").tap();
		// iOS lets go of the syllable only with the focus, which the program does not hear of.
		await expect(field(page)).toHaveValue("\u200b");
		await expect(field(page)).toBeFocused();
		expect(await replies()).toBe(heard);
		expect(await typed(page)).toBe("호\x1b[D");
	});

	test("an arrow goes on while it is held", async ({ page }) => {
		await open(page);
		await key(page, "Right arrow").hover();
		await page.mouse.down();
		await expect
			.poll(() => page.evaluate(() => window.shell.typed.length))
			.toBeGreaterThan(8);
		await page.mouse.up();
		expect((await typed(page)).replaceAll("\x1b[C", "")).toBe("");
		await page.waitForTimeout(200);
		expect(await typed(page)).toBe("");

		// Let go beside the key, it leaves the next press whole.
		await key(page, "Right arrow").hover();
		await page.mouse.down();
		await expect.poll(() => typed(page)).not.toBe("");
		await page.mouse.move(10, 10);
		await page.mouse.up();
		await typed(page);
		await key(page, "Right arrow").press("Enter");
		expect(await typed(page)).toBe("\x1b[C");
	});

	/** What a keyboard on the screen does: it puts `text` where the last `taken` characters were. */
	const put = (page: Page, text: string, taken = 0) =>
		field(page).evaluate(
			(field: HTMLTextAreaElement, { text, taken }) => {
				const change = (inputType: string, data: string | null, to: string) => {
					const about = { inputType, data, bubbles: true, composed: true };
					field.dispatchEvent(new InputEvent("beforeinput", about));
					field.value = to;
					field.dispatchEvent(new InputEvent("input", about));
				};
				field.dispatchEvent(
					new KeyboardEvent("keydown", {
						key: text || "Backspace",
						keyCode: text ? 0 : 8,
						bubbles: true,
					}),
				);
				if (taken)
					change("deleteContentBackward", null, field.value.slice(0, -taken));
				if (text) change("insertText", text, field.value + text);
				field.dispatchEvent(
					new KeyboardEvent("keyup", { key: text, bubbles: true }),
				);
			},
			{ text, taken },
		);

	test("a syllable that the keyboard writes anew is written anew in the shell", async ({
		page,
	}) => {
		await open(page);
		await field(page).focus();
		await put(page, "ㅎ");
		await put(page, "하", 1);
		await put(page, "한", 1);
		await put(page, "ㄱ");
		expect(await typed(page)).toBe("ㅎ\x7f하\x7f한ㄱ");
		// Backspace takes the last letter, and then the syllable before it apart.
		await put(page, "", 1);
		await put(page, "하", 1);
		expect(await typed(page)).toBe("\x7f\x7f하");

		// The shell's cursor went elsewhere, so the next Backspace is not about that syllable.
		await key(page, "Left arrow").tap();
		await typed(page);
		await put(page, "", 1);
		await put(page, "", 1);
		expect(await typed(page)).toBe("\x7f\x7f");

		// Ctrl and the key that has both ㅊ and C.
		await key(page, "Ctrl").tap();
		await put(page, "ㅊ");
		expect(await typed(page)).toBe("\x03");
	});

	test("what comes without a key after one of the row is typed too", async ({
		page,
	}) => {
		await open(page);
		await field(page).focus();
		await key(page, "Esc").tap();
		await field(page).evaluate((field: HTMLTextAreaElement) => {
			field.dispatchEvent(new InputEvent("beforeinput", { bubbles: true }));
			field.value += "spoken words";
			field.dispatchEvent(new InputEvent("input", { bubbles: true }));
		});
		expect(await typed(page)).toBe("\x1bspoken words");
	});

	test("a word that Android composes is typed as it comes", async ({
		page,
		browserName,
	}) => {
		test.skip(
			browserName !== "chromium",
			"Only Chromium can be told to compose",
		);
		await open(page);
		await field(page).focus();
		const browser = await page.context().newCDPSession(page);
		const compose = (text: string) =>
			browser.send("Input.imeSetComposition", {
				text,
				selectionStart: text.length,
				selectionEnd: text.length,
			});
		await compose("g");
		await compose("gi");
		await compose("git");
		expect(await typed(page)).toBe("git");
		await browser.send("Input.insertText", { text: "got" });
		expect(await typed(page)).toBe("\x7f\x7fot");

		// Ctrl takes the first letter of the word that the keyboard would go on to make.
		await key(page, "Ctrl").tap();
		await compose("c");
		expect(await typed(page)).toBe("\x03");
		await compose("l");
		expect(await typed(page)).toBe("l");
	});

	test("a finger moves through what scrolled off, and turns the wheel of a program", async ({
		page,
	}) => {
		await open(page);
		await write(
			page,
			Array.from({ length: 200 }, (_, n) => `line ${n}`).join("\r\n"),
		);
		await expect(rows(page).getByText("line 199")).toBeVisible();
		/** Draws a finger over the terminal, resting before it leaves. */
		const drag = (way: number) =>
			page.locator(".xterm-screen").evaluate(async (screen, way) => {
				// Only some browsers can make a real one.
				const send = (type: string, ...at: number[]) =>
					screen.dispatchEvent(
						Object.assign(
							new Event(type, { bubbles: true, cancelable: true }),
							{ touches: at.map((clientY) => ({ clientX: 100, clientY })) },
						),
					);
				send("touchstart", 300);
				for (let step = 1; step <= 10; step++)
					send("touchmove", 300 + (way * step) / 10);
				await new Promise((done) => setTimeout(done, 100));
				send("touchend");
			}, way);
		await drag(160);
		await expect(rows(page).getByText("line 199")).toBeHidden();
		await expect(rows(page).getByText("line 189")).toBeVisible();
		expect(await typed(page)).toBe("");

		// `less` and the like have the whole screen, and take the arrows for the wheel.
		await write(page, "\x1b[?1049h");
		await expect(rows(page).getByText("line 189")).toBeHidden();
		await drag(-40);
		expect(await typed(page)).toBe("\x1b[B\x1b[B");
	});
});
