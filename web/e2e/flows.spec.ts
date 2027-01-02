import { code, expect, session, test } from "./fake";

const phone = { width: 390, height: 844 };
const composer = { name: "Reply" };

test("a code pairs and shows the threads", async ({ page, server: _ }) => {
	await page.goto("/");
	await page.getByLabel("Pairing code").fill("WRONG");
	await page.getByRole("button", { name: "Connect" }).click();
	await expect(page.getByText("This pairing code is invalid")).toBeVisible();
	await page.getByLabel("Pairing code").fill(code);
	await page.getByRole("button", { name: "Connect" }).click();
	await expect(
		page.getByRole("button", { name: "Second thread" }),
	).toBeVisible();
});

test("a pairing link pairs and leaves its code nowhere", async ({
	page,
	server: _,
}) => {
	await page.goto(`/pair?token=${code}`);
	await expect(
		page.getByRole("button", { name: "Second thread" }),
	).toBeVisible();
	expect(new URL(page.url()).pathname).toBe("/");
	expect(page.url()).not.toContain(code);
	await page.goto("about:blank");
	await page.goBack();
	expect(page.url()).not.toContain(code);
});

test("a thread's address opens it, also after a reload", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	const title = page.getByRole("heading", {
		name: "Replay showcase",
		level: 1,
	});
	await expect(title).toBeVisible();
	await expect(
		page.getByText("The project has a single math module."),
	).toBeVisible();
	await page.reload();
	await expect(title).toBeVisible();
});

test("a list and a thread that came compressed show as they do otherwise", async ({
	page,
	server,
}) => {
	server.compresses = true;
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	await expect(
		page.getByText("The project has a single math module."),
	).toBeVisible();
	await expect(
		page.getByRole("button", { name: "Second thread" }),
	).toBeVisible();
	expect(server.compressed).toBe(2);
});

test("a thread an agent started has an address too", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Started by an agent" }).click();
	await expect(page).toHaveURL("/threads/mcp_3Alaunch_3A0a1b");
	await page.reload();
	await expect(
		page.getByRole("heading", { name: "Started by an agent", level: 1 }),
	).toBeVisible();
});

test("an address of no thread says so", async ({ page, server }) => {
	await server.pairedBefore();
	await page.goto("/threads/gone");
	await expect(page.getByText("Couldn’t open this thread.")).toBeVisible();
	await page.getByRole("button", { name: "Second thread" }).click();
	await expect(
		page.getByRole("heading", { name: "Second thread", level: 1 }),
	).toBeVisible();
});

test("an approval is answered, and then a reply goes out", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	// A request comes first, so a reply has to wait for it.
	await expect(
		page.getByText("Respond to the pending request first."),
	).toBeVisible();
	await page.getByRole("button", { name: "Approve", exact: true }).click();
	await expect(page.getByRole("heading", { name: "Done" })).toBeInViewport();
	expect(server.commands).toMatchObject([
		{
			type: "runtime-request.respond",
			threadId: server.thread,
			decision: "accept",
		},
	]);

	const reply = page.getByRole("textbox", composer);
	await reply.fill("Now subtract.");
	await page.getByRole("button", { name: "Send", exact: true }).click();
	await expect(
		page.getByRole("article", { name: "You" }).getByText("Now subtract."),
	).toBeInViewport();
	await expect(reply).toHaveValue("");
	expect(server.commands[1]).toMatchObject({
		type: "message.dispatch",
		threadId: server.thread,
		text: "Now subtract.",
	});
});

test("a lost connection says so, keeps what was typed and comes back", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	await page.getByRole("button", { name: "Approve", exact: true }).click();
	const reply = page.getByRole("textbox", composer);
	await reply.fill("Typed before");
	const send = page.getByRole("button", { name: "Send", exact: true });
	await expect(send).toBeEnabled();
	await server.goAway();
	await expect(
		page.getByText("Server unreachable. Reconnecting…"),
	).toBeVisible();
	await expect(send).toBeDisabled();
	server.comeBack();
	await expect(send).toBeEnabled();
	await expect(reply).toHaveValue("Typed before");
});

test("the server hears that the user saw a thread they opened", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Second thread" }).click();
	await expect.poll(() => server.seen).toHaveLength(1);
});

test("a search narrows the list, and a group stays folded after a reload", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	const second = page.getByRole("button", { name: "Second thread" });
	const others = page.getByRole("button", { name: "Started by an agent" });
	const search = page.getByRole("searchbox", { name: "Search" });
	await search.fill("second");
	await expect(others).toBeHidden();
	await expect(second).toBeVisible();
	await search.fill("nowhere");
	await expect(page.getByText("No thread matches.")).toBeVisible();
	await search.fill("");

	const group = page.getByRole("button", { name: "Sample project" });
	await group.click();
	await expect(second).toBeHidden();
	await page.reload();
	await expect(group).toHaveAttribute("aria-expanded", "false");
	await group.click();
	await expect(second).toBeVisible();
});

test("a panic in the rules goes by unseen and takes nothing that was typed", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	await page.getByRole("button", { name: "Approve", exact: true }).click();
	const reply = page.getByRole("textbox", composer);
	await reply.fill("Typed before");
	const search = page.getByRole("searchbox", { name: "Search" });
	await search.fill("second");
	await server.breakRules(1);
	await page.evaluate(() => window.dispatchEvent(new Event("focus")));
	const second = page.getByRole("button", { name: "Second thread" });
	await expect(
		page.getByRole("button", { name: "Started by an agent" }),
	).toBeHidden();
	await expect(second).toBeVisible();
	await expect(search).toHaveValue("second");
	await expect(reply).toHaveValue("Typed before");
	await expect(page.getByText("Connected")).toBeVisible();

	// Broken again at once, it says so, and starts over as the user asks.
	await server.breakRules(1);
	await search.fill("");
	await expect(page.getByText("Something went wrong in tern.")).toBeVisible();
	await expect(reply).toHaveValue("Typed before");
	await page.getByRole("button", { name: "Try again" }).click();
	await expect(page.getByText("Connected")).toBeVisible();
	await second.click();
	await expect(
		page.getByRole("heading", { name: "Second thread", level: 1 }),
	).toBeVisible();
});

test("what the agent does leaves a reader where they are", async ({
	page,
	server,
}) => {
	await page.setViewportSize({ width: 1440, height: 420 });
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	const answer = page.getByText("The project has a single math module.");
	await expect(answer).toBeInViewport();
	await answer.hover();
	await page.mouse.wheel(0, -2000);
	const question = page.getByRole("article", { name: "You" });
	await expect(question).toBeInViewport();
	server.finish();
	const latest = page.getByRole("button", { name: "Jump to latest" });
	await expect(latest).toBeVisible();
	await expect(page.getByText("Approve", { exact: true })).toBeHidden();
	await expect(question).toBeInViewport();
	await latest.click();
	await expect(page.getByText("and the tests pass.")).toBeVisible();
	await expect(latest).toBeHidden();
});

test("a finger or a wheel that moves nothing at the end leaves it following", async ({
	page,
	server,
}) => {
	await page.setViewportSize({ width: 1440, height: 520 });
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	const list = page.getByRole("main").locator("[data-virtuoso-scroller]");
	await expect(
		page.getByText("The project has a single math module."),
	).toBeVisible();
	const untilEnd = () =>
		list.evaluate(
			({ scrollHeight, scrollTop, clientHeight }) =>
				scrollHeight - scrollTop - clientHeight,
		);
	await expect.poll(untilEnd).toBeLessThan(2);
	// Playwright has no finger that moves in WebKit, so these are its events alone.
	await list.evaluate((list) => {
		const message = list.querySelector("article");
		if (!message) throw new Error("no message");
		for (const [type, touches] of [
			["touchstart", [{ clientY: 300 }]],
			["touchmove", [{ clientY: 200 }]],
			["touchmove", [{ clientY: 203 }]],
			["touchend", []],
		] as const) {
			const event = new Event(type, { bubbles: true });
			Object.defineProperty(event, "touches", { value: touches });
			message.dispatchEvent(event);
		}
		// As a long code block, which scrolls in itself.
		message.style.maxHeight = "30px";
		message.style.overflow = "auto";
		message.scrollTop = 20;
		message.dispatchEvent(
			new WheelEvent("wheel", { deltaY: -10, bubbles: true }),
		);
	});
	server.finish();
	await expect(page.getByText("and the tests pass.")).toBeVisible();
	await expect.poll(untilEnd).toBeLessThan(2);
});

test("who scrolled up a little stays there as the answer goes on", async ({
	page,
	server,
}) => {
	await page.setViewportSize({ width: 1440, height: 520 });
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	await expect(
		page.getByText("The project has a single math module."),
	).toBeVisible();
	server.finish();
	const answer = page.getByRole("article").last();
	await expect(answer).toContainText("and the tests pass.");
	const list = page.getByRole("main").locator("[data-virtuoso-scroller]");
	await list.evaluate(async (list) => {
		const rest = () => new Promise((done) => setTimeout(done, 700));
		const touch = (type: string, clientY?: number) => {
			const event = new Event(type, { bubbles: true });
			const touches = clientY === undefined ? [] : [{ clientY }];
			Object.defineProperty(event, "touches", { value: touches });
			list.dispatchEvent(event);
		};
		const goAbove = (rest: number) => {
			list.scrollTop = list.scrollHeight - list.clientHeight - rest;
		};
		await rest();
		touch("touchstart", 200);
		touch("touchmove", 290);
		goAbove(140);
		// A finger turns back a little as it leaves.
		touch("touchmove", 289);
		touch("touchend");
		await rest();
		// Virtuoso takes it down again in Safari, by as much as an answer grew meanwhile.
		goAbove(52);
		await rest();
	});
	await answer.evaluate((answer) => {
		answer.style.paddingBottom = "300px";
	});
	await page.waitForTimeout(700);
	expect(
		await list.evaluate(
			({ scrollHeight, scrollTop, clientHeight }) =>
				scrollHeight - scrollTop - clientHeight,
		),
	).toBeGreaterThan(300);
});

test.describe("on a phone", () => {
	test.use({ viewport: phone, hasTouch: true });

	test("Back goes from a thread to the list, where it was", async ({
		page,
		server,
	}) => {
		await server.pairedBefore();
		await page.goto("/");
		const row = page.getByRole("button", { name: "Replay showcase" });
		await row.click();
		await expect(
			page.getByText("The project has a single math module."),
		).toBeVisible();
		await expect(row).toBeHidden();
		await page.getByRole("button", { name: "All threads" }).click();
		await expect(page).toHaveURL("/");
		await expect(row).toBeFocused();
		// That was the browser's own step back, so Forward opens the thread again.
		await page.goForward();
		await expect(page).toHaveURL(`/threads/${server.thread}`);
		await page.goBack();
		await expect(row).toBeVisible();
	});

	test("what the agent does and asks comes into sight by itself", async ({
		page,
		server,
	}) => {
		server.rest();
		await server.pairedBefore();
		await page.goto(`/threads/${server.thread}`);
		await expect(page.getByText("No messages yet.")).toBeVisible();
		server.work();
		await expect(
			page.getByRole("button", { name: "Approve", exact: true }),
		).toBeInViewport({ ratio: 1 });
	});

	test("a thread opened by its address goes up to the list too", async ({
		page,
		server,
	}) => {
		await server.pairedBefore();
		await page.goto(`/threads/${server.thread}`);
		await page.getByRole("button", { name: "All threads" }).click();
		await expect(page).toHaveURL("/");
		await expect(
			page.getByRole("button", { name: "Second thread" }),
		).toBeVisible();
	});
});

test("the keyboard alone pairs, opens a thread, answers, replies and signs out", async ({
	page,
	server: _,
	browserName,
}) => {
	// Safari on macOS keeps Tab for fields, and goes to every control with Option.
	const tab =
		browserName === "webkit" && process.platform === "darwin"
			? "Alt+Tab"
			: "Tab";
	async function tabTo(
		name: string | RegExp,
		role: "button" | "textbox" = "button",
	) {
		const target = page.getByRole(role, { name });
		await expect(target).toBeVisible();
		for (let presses = 0; presses < 30; presses++) {
			if (
				await target.evaluate((element) => element === document.activeElement)
			)
				return;
			await page.keyboard.press(tab);
		}
		throw new Error(`Tab does not reach ${name}`);
	}
	await page.goto("/");
	await tabTo("Pairing code", "textbox");
	await page.keyboard.type(code);
	await page.keyboard.press("Enter");
	await tabTo(/^Replay showcase/);
	await page.keyboard.press("Enter");
	await tabTo("Approve");
	await page.keyboard.press("Enter");
	await expect(page.getByRole("heading", { name: "Done" })).toBeVisible();
	await tabTo("Reply", "textbox");
	await page.keyboard.type("Thanks");
	await tabTo("Send");
	await page.keyboard.press("Enter");
	await expect(
		page.getByRole("article", { name: "You" }).getByText("Thanks"),
	).toBeVisible();
	await page.reload();
	await tabTo("Application menu");
	await page.keyboard.press("Enter");
	await expect(page.getByRole("menuitem", { name: "Sign Out" })).toBeFocused();
	await page.keyboard.press("Enter");
	await expect(
		page.getByRole("alertdialog", { name: "Sign out?" }),
	).toBeVisible();
	await tabTo("Sign Out");
	await page.keyboard.press("Enter");
	await expect(page.getByLabel("Pairing code")).toBeVisible();
});

test("a session that the server ended asks for a new code and says why", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	await expect(
		page.getByRole("button", { name: "Second thread" }),
	).toBeVisible();
	server.ended.push("revoked on the computer");
	await server.goAway();
	server.comeBack();
	await expect(page.getByText("Your session ended.")).toBeVisible();
	await expect(page.getByLabel("Pairing code")).toBeVisible();
	expect(
		await page.evaluate((key) => localStorage.getItem(key), session),
	).toBeNull();
});

test("signing out asks first, ends the session and forgets it", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto(`/threads/${server.thread}`);
	const menu = page.getByRole("button", { name: "Application menu" });
	await menu.click();
	await page.getByRole("menuitem", { name: "Sign Out" }).click();
	await page.getByRole("button", { name: "Cancel" }).click();
	await expect(menu).toBeFocused();
	expect(server.ended).toEqual([]);
	await menu.click();
	await page.getByRole("menuitem", { name: "Sign Out" }).click();
	await page.getByRole("button", { name: "Sign Out" }).click();
	await expect(page.getByLabel("Pairing code")).toBeVisible();
	await expect(page).toHaveURL("/");
	await expect.poll(() => server.ended).toEqual(["Bearer paired"]);
	expect(
		await page.evaluate((key) => localStorage.getItem(key), session),
	).toBeNull();
});
