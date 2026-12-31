import { getEventListeners } from "node:events";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ReconnectingRpc } from "./rpc";

class TestSocket {
	readyState = 1;
	/** Whether the server behind it still answers. */
	alive = true;
	onopen?: () => void;
	onclose?: () => void;
	onmessage?: (event: { data: string }) => void;
	pings = 0;
	send = (text: string) => {
		if (JSON.parse(text)._tag !== "Ping") return;
		this.pings++;
		if (this.alive) setTimeout(() => this.receive('{"_tag":"Pong"}'), 100);
	};
	close = vi.fn(() => {
		this.readyState = 3;
		this.onclose?.();
	});

	receive(data: string) {
		this.onmessage?.({ data });
	}
}

const otherFrame = '{"_tag":"Chunk","requestId":"1","values":[]}';
const noNetwork = () => Promise.reject(new Error("no network"));

let page: EventTarget & { visibilityState: string };
let clients: ReconnectingRpc[];

beforeEach(() => {
	vi.useFakeTimers();
	page = Object.assign(new EventTarget(), { visibilityState: "visible" });
	vi.stubGlobal("window", new EventTarget());
	vi.stubGlobal("document", page);
	clients = [];
});

afterEach(() => {
	for (const client of clients) client.stop();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

function hide() {
	page.visibilityState = "hidden";
	page.dispatchEvent(new Event("visibilitychange"));
}

function show() {
	page.visibilityState = "visible";
	page.dispatchEvent(new Event("visibilitychange"));
}

function online() {
	window.dispatchEvent(new Event("online"));
}

function restoreFromPageCache() {
	window.dispatchEvent(
		Object.assign(new Event("pageshow"), { persisted: true }),
	);
}

/** Lets the clock run on without the page's timers, as when it is frozen. */
function freeze(ms: number) {
	vi.setSystemTime(Date.now() + ms);
}

function start({ loaded = true } = {}) {
	const sockets: TestSocket[] = [];
	const states: string[] = [];
	const url = vi.fn(async () => new URL("ws://localhost/ws"));
	const client = new ReconnectingRpc(
		url,
		(state) => states.push(state),
		(_rpc, _restart, ready) => {
			if (loaded) ready();
		},
		() => {
			const socket = new TestSocket();
			sockets.push(socket);
			return socket as unknown as WebSocket;
		},
	);
	clients.push(client);
	return { client, sockets, states, url };
}

async function connected(options?: { loaded: boolean }) {
	const started = start(options);
	await vi.advanceTimersByTimeAsync(0);
	started.sockets[0].onopen?.();
	return started;
}

/** A client without a network whose next try is 15 seconds away. */
async function waiting() {
	const started = start();
	started.url.mockImplementation(noNetwork);
	await vi.advanceTimersByTimeAsync(0);
	started.sockets[0].close();
	await vi.advanceTimersByTimeAsync(500 + 1000 + 2000 + 4000 + 8000);
	await vi.advanceTimersByTimeAsync(2000);
	started.url.mockClear();
	return started;
}

test.each([
	["the page becomes visible", show],
	["the network returns", online],
	["the page comes back from the page cache", restoreFromPageCache],
])("ends the wait for the next try at once when %s", async (_name, wake) => {
	const { url } = await waiting();
	wake();
	expect(url).toHaveBeenCalledTimes(1);
});

test("opens one socket when the signs of a wake come together", async () => {
	const { sockets, url } = await waiting();
	url.mockImplementation(async () => new URL("ws://localhost/ws"));
	hide();
	freeze(600000);
	show();
	restoreFromPageCache();
	online();
	await vi.advanceTimersByTimeAsync(0);
	online();
	await vi.advanceTimersByTimeAsync(5000);
	expect(url).toHaveBeenCalledTimes(1);
	expect(sockets).toHaveLength(2);
	expect(sockets[1].close).not.toHaveBeenCalled();
});

test("goes on with the longer waits when the network is not back yet", async () => {
	const { url } = await waiting();
	online();
	await vi.advanceTimersByTimeAsync(14999);
	expect(url).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(1);
	expect(url).toHaveBeenCalledTimes(2);
});

test("tries once a second at most while the network comes and goes", async () => {
	const { url } = await waiting();
	for (let i = 0; i < 99; i++) {
		online();
		await vi.advanceTimersByTimeAsync(100);
	}
	expect(url).toHaveBeenCalledTimes(10);
});

test("tries soon after a wake even when the clock was set back", async () => {
	const { url } = await waiting();
	freeze(-3600000);
	online();
	await vi.advanceTimersByTimeAsync(1000);
	expect(url).toHaveBeenCalledTimes(1);
});

test("tries again at once when the try it slept through fails", async () => {
	const { url } = await waiting();
	let fail: (() => void) | undefined;
	url.mockImplementationOnce(
		() =>
			new Promise((_resolve, reject) => {
				fail = () => reject(new Error("timed out"));
			}),
	);
	online();
	hide();
	freeze(600000);
	show();
	expect(url).toHaveBeenCalledTimes(1);
	fail?.();
	await vi.advanceTimersByTimeAsync(0);
	expect(url).toHaveBeenCalledTimes(2);
	await vi.advanceTimersByTimeAsync(14999);
	expect(url).toHaveBeenCalledTimes(2);
});

test("a wake changes nothing while the socket still answers", async () => {
	const { sockets, states } = await connected();
	for (let i = 0; i < 5; i++) {
		hide();
		freeze(600000);
		show();
		online();
		await vi.advanceTimersByTimeAsync(20000);
	}
	expect(sockets).toHaveLength(1);
	expect(states).toEqual(["connecting"]);
});

test.each([
	["the page becomes visible", show],
	["the network returns", online],
])("replaces a dead socket within 5 seconds when %s", async (_name, wake) => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	wake();
	await vi.advanceTimersByTimeAsync(4999);
	expect(sockets[0].close).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(500);
	expect(sockets).toHaveLength(2);
});

test("frames kept from before the sleep do not pass for an answer", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	hide();
	freeze(600000);
	show();
	sockets[0].receive(otherFrame);
	await vi.advanceTimersByTimeAsync(5000);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
});

test("frames that keep coming hold the socket while the answer is behind them", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	show();
	for (let i = 0; i < 5; i++) {
		await vi.advanceTimersByTimeAsync(4000);
		sockets[0].receive(otherFrame);
	}
	expect(sockets[0].close).not.toHaveBeenCalled();
});

test("gives the first snapshot longer than a socket that is live", async () => {
	const { sockets } = await connected({ loaded: false });
	sockets[0].alive = false;
	online();
	await vi.advanceTimersByTimeAsync(14999);
	expect(sockets[0].close).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
});

test("a page that sleeps again during the probe asks anew when it is back", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	show();
	await vi.advanceTimersByTimeAsync(3000);
	hide();
	freeze(600000);
	await vi.advanceTimersByTimeAsync(3000);
	expect(sockets[0].close).not.toHaveBeenCalled();
	show();
	await vi.advanceTimersByTimeAsync(4999);
	expect(sockets[0].close).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
});

test("a short sleep during the probe does not use up its time", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	show();
	await vi.advanceTimersByTimeAsync(1000);
	hide();
	await vi.advanceTimersByTimeAsync(3000);
	show();
	await vi.advanceTimersByTimeAsync(4999);
	expect(sockets[0].close).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
});

test("a computer that sleeps during the probe does not count as silence", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	online();
	freeze(600000);
	await vi.advanceTimersByTimeAsync(5000);
	expect(sockets[0].close).not.toHaveBeenCalled();
	sockets[0].alive = true;
	sockets[0].receive('[{"_tag":"Pong"},{"_tag":"Pong"}]');
	await vi.advanceTimersByTimeAsync(20000);
	expect(sockets[0].close).not.toHaveBeenCalled();
});

test("finds a dead socket after a sleep the page was not told of", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	freeze(600000);
	await vi.advanceTimersByTimeAsync(10000);
	expect(sockets[0].close).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(5000);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
});

test("drops a silent socket without any wake after 35 seconds", async () => {
	const { sockets } = await connected();
	sockets[0].alive = false;
	await vi.advanceTimersByTimeAsync(39999);
	expect(sockets[0].close).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(sockets[0].close).toHaveBeenCalledTimes(1);
});

test("stop during a probe ends it and leaves no listener or timer", async () => {
	const { client, sockets, url } = await connected();
	sockets[0].alive = false;
	online();
	expect(getEventListeners(window, "online")).toHaveLength(1);
	client.stop();
	for (const name of ["online", "pageshow"])
		expect(getEventListeners(window, name)).toHaveLength(0);
	expect(getEventListeners(page, "visibilitychange")).toHaveLength(0);
	expect(vi.getTimerCount()).toBe(0);
	online();
	show();
	expect(url).toHaveBeenCalledTimes(1);
	expect(sockets[0].pings).toBe(1);
});

test("a client replaced at once, as React's double effects do, leaves one that wakes", async () => {
	const first = start();
	first.client.stop();
	const second = await connected();
	online();
	expect(first.sockets).toHaveLength(0);
	expect(second.sockets[0].pings).toBe(1);
	expect(getEventListeners(window, "online")).toHaveLength(1);
});
