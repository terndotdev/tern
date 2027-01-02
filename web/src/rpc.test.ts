import { gzipSync } from "node:zlib";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ConnectionError, checkVersion } from "./auth";
import { ORCHESTRATION_PROTOCOL_VERSION } from "./protocol/generated";
import { ReconnectingRpc, RpcConnection } from "./rpc";
import { fullShell, shellMethod } from "./shell";

class TestSocket {
	readyState = 1;
	onopen?: () => void;
	onclose?: () => void;
	onmessage?: (event: { data: string | ArrayBuffer }) => void;
	send = vi.fn();
	close = vi.fn(() => this.onclose?.());
}

beforeEach(() => {
	vi.stubGlobal("window", new EventTarget());
	vi.stubGlobal("document", new EventTarget());
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

test("matches unary results and errors by ID across a batched frame", async () => {
	const socket = new TestSocket();
	const rpc = new RpcConnection(socket as unknown as WebSocket);
	const first = rpc.call("server.getSettings", undefined);
	const second = rpc.call("server.getConfig", undefined);
	rpc.receive(
		JSON.stringify([
			{
				_tag: "Exit",
				requestId: "2",
				exit: { _tag: "Success", value: { config: true } },
			},
			{
				_tag: "Exit",
				requestId: 1,
				exit: { _tag: "Failure", cause: [{ _tag: "Fail" }] },
			},
		]),
	);
	await expect(second).resolves.toEqual({ config: true });
	await expect(first).rejects.toMatchObject({ kind: "failed" });
});

test("reconnects with a fresh ticket and a typed shell subscription", async () => {
	vi.useFakeTimers();
	const sockets: TestSocket[] = [];
	const url = vi.fn(async () => new URL("ws://localhost/ws"));
	const state = vi.fn();
	const client = new ReconnectingRpc(
		url,
		state,
		(rpc) => {
			rpc.subscribe(shellMethod, fullShell, vi.fn(), vi.fn());
		},
		() => {
			const socket = new TestSocket();
			sockets.push(socket);
			return socket as unknown as WebSocket;
		},
	);
	try {
		await vi.advanceTimersByTimeAsync(0);
		sockets[0].onopen?.();
		sockets[0].onclose?.();
		await vi.advanceTimersByTimeAsync(499);
		expect(sockets).toHaveLength(1);
		await vi.advanceTimersByTimeAsync(1);
		sockets[1].onopen?.();
		expect(url).toHaveBeenCalledTimes(2);
		for (const socket of sockets) {
			expect(JSON.parse(socket.send.mock.calls[0][0])).toMatchObject({
				tag: shellMethod,
				payload: { requestCompletionMarker: true },
				headers: [],
			});
		}
	} finally {
		client.stop();
	}
});

const chunk = (value: unknown) =>
	JSON.stringify({ _tag: "Chunk", requestId: "1", values: [value] });

/** A client that follows one stream, its socket, and what it got. */
async function following() {
	const socket = new TestSocket();
	const items: unknown[] = [];
	const urls: URL[] = [];
	const client = new ReconnectingRpc(
		async () => new URL("ws://localhost/ws?wsTicket=ticket"),
		vi.fn(),
		(rpc) => {
			rpc.subscribe(
				shellMethod,
				fullShell,
				(item) => items.push(item),
				vi.fn(),
			);
		},
		(url) => {
			urls.push(url);
			return socket as unknown as WebSocket;
		},
	);
	await vi.waitFor(() => expect(urls).toHaveLength(1));
	socket.onopen?.();
	const receive = (data: string | ArrayBuffer) => socket.onmessage?.({ data });
	return { client, socket, items, receive, url: urls[0] };
}

test("reads compressed messages in the order they came among others", async () => {
	const { client, items, receive, url } = await following();
	expect(url.search).toBe("?wsTicket=ticket&compression=gzip");
	receive(chunk("first"));
	receive(new Uint8Array(gzipSync(chunk("스레드".repeat(9999)))).buffer);
	receive(chunk("third"));
	receive(new Uint8Array(gzipSync(chunk("fourth"))).buffer);
	await vi.waitFor(() => expect(items).toHaveLength(4));
	receive(chunk("last"));
	expect(items).toEqual([
		"first",
		"스레드".repeat(9999),
		"third",
		"fourth",
		"last",
	]);
	client.stop();
});

test("a compressed message that cannot be read ends the connection", async () => {
	const { client, socket, items, receive } = await following();
	receive(new Uint8Array([1, 2, 3]).buffer);
	receive(chunk("after it"));
	await vi.waitFor(() => expect(socket.close).toHaveBeenCalled());
	expect(items).toEqual([]);
	client.stop();
});

test("stopping during ticket refresh prevents a delayed connection", async () => {
	let complete: ((url: URL) => void) | undefined;
	const open = vi.fn();
	const client = new ReconnectingRpc(
		() =>
			new Promise((resolve) => {
				complete = resolve;
			}),
		vi.fn(),
		vi.fn(),
		open,
	);
	client.stop();
	complete?.(new URL("ws://localhost/ws"));
	await Promise.resolve();
	expect(open).not.toHaveBeenCalled();
});

test("checks the server version and treats mismatch as a terminal result", async () => {
	vi.useFakeTimers();
	vi.stubGlobal("fetch", async () =>
		Response.json({
			environmentId: "fake",
			orchestrationProtocolVersion: ORCHESTRATION_PROTOCOL_VERSION + 1,
		}),
	);
	await expect(checkVersion(new AbortController().signal)).rejects.toEqual(
		new ConnectionError("versionMismatch"),
	);
	const state = vi.fn();
	const open = vi.fn();
	const client = new ReconnectingRpc(
		async (signal) => {
			await checkVersion(signal);
			return new URL("ws://localhost/ws");
		},
		state,
		vi.fn(),
		open,
	);
	try {
		await vi.advanceTimersByTimeAsync(30000);
		expect(state.mock.calls).toEqual([["connecting"], ["versionMismatch"]]);
		expect(open).not.toHaveBeenCalled();
	} finally {
		client.stop();
	}
});

test.each(["providers:manage", "orchestration:operate"])(
	"preserves a named authorization refusal for %s",
	async (permission) => {
		const socket = new TestSocket();
		const rpc = new RpcConnection(socket as unknown as WebSocket);
		const request = rpc.call("server.getSettings", undefined);
		rpc.receive(
			JSON.stringify({
				_tag: "Exit",
				requestId: 1,
				exit: {
					_tag: "Failure",
					cause: [
						{
							_tag: "Fail",
							error: {
								_tag: "EnvironmentAuthorizationError",
								requiredPermission: permission,
							},
						},
					],
				},
			}),
		);
		await expect(request).rejects.toMatchObject({
			kind: "forbidden",
			requiredPermission: permission,
		});
	},
);
