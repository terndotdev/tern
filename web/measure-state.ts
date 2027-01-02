// Serves the page that measures the desktop's rules in a browser, with a made-up server behind
// it, and prints what the page found (docs/web.md, "Measuring"). Nothing here is part of tern:
// it holds no real thread, knows no tern-server and answers nothing but this page.
//
//     node measure-state.ts [--host 127.0.0.1] [--port 4321] [--changes 5]
//         [--cert <file> --key <file>] [--steps engine,inputs]
//
// `--host` is the address it listens on. Only name another than this computer's own to measure a
// phone on the same network, and stop it right after: whoever is on that network can open it.

import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import {
	createServer,
	type IncomingMessage,
	type ServerResponse,
} from "node:http";
import { createServer as createSecureServer } from "node:https";
import { join, normalize } from "node:path";
import type { Duplex } from "node:stream";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { gzipSync } from "node:zlib";
import { policy } from "./server-policy.ts";
import { beginning, changed, changes, fakeServer } from "./src/state/fake.ts";

const { values: options } = parseArgs({
	options: {
		host: { type: "string", default: "127.0.0.1" },
		port: { type: "string", default: "4321" },
		threads: { type: "string", default: "1000" },
		/** How many threads change each second. */
		changes: { type: "string", default: "5" },
		/** For HTTPS, which Safari on a phone needs to compile anything (docs/web.md). */
		cert: { type: "string" },
		key: { type: "string" },
		/** What is measured at the bare address, so a phone needs no more typed. */
		steps: { type: "string" },
	},
});
const build = fileURLToPath(new URL("./dist-state/", import.meta.url));

/** `gzip`: files and large messages go as tern-server sends them over plain HTTP. */
type Line = { bytesPerSecond: number; delay: number; gzip: boolean };

/** The first part of the address names the line that is played. */
const lines = new Map<string, Line>([
	["fast", { bytesPerSecond: Number.POSITIVE_INFINITY, delay: 0, gzip: true }],
	// What browsers' developer tools call slow 4G: 1.6 Mbit/s and 150 ms.
	["slow", { bytesPerSecond: 200_000, delay: 150, gzip: true }],
	// The same with nothing compressed, as tern-server sent all before #1900.
	["plain", { bytesPerSecond: 200_000, delay: 150, gzip: false }],
]);

const types: Record<string, string> = {
	html: "text/html; charset=utf-8",
	js: "text/javascript; charset=utf-8",
	css: "text/css; charset=utf-8",
	wasm: "application/wasm",
};

const wait = (time: number) =>
	new Promise((resolve) => setTimeout(resolve, time));

/** When the line has sent all that was given to it before. */
let free = 0;

/** Sends `bytes` no faster than the line does. Everything on a line shares it. */
async function pace(line: Line, bytes: Buffer, write: (part: Buffer) => void) {
	if (line.bytesPerSecond === Number.POSITIVE_INFINITY) return write(bytes);
	await wait(line.delay);
	const size = 8192;
	for (let start = 0; start < bytes.length; start += size) {
		const part = bytes.subarray(start, start + size);
		const now = performance.now();
		free = Math.max(free, now) + (part.length / line.bytesPerSecond) * 1000;
		await wait(free - now);
		write(part);
	}
}

/** Compressing takes longer than sending on a fast line, so each file is compressed once. */
const compressed = new Map<string, Buffer>();

function gzipped(name: string, file: Buffer) {
	const made = compressed.get(name) ?? gzipSync(file, { level: 9 });
	compressed.set(name, made);
	return made;
}

async function serve(response: ServerResponse, line: Line, name: string) {
	const type = types[name.split(".").pop() ?? ""];
	const path = normalize(join(build, name));
	let file: Buffer;
	try {
		if (!type || !path.startsWith(build)) throw new Error("no such file");
		file = readFileSync(path);
	} catch {
		response.writeHead(404).end();
		return;
	}
	const body = line.gzip ? gzipped(name, file) : file;
	response.writeHead(200, {
		"Content-Type": type,
		"Content-Length": body.length,
		"Content-Security-Policy": policy,
		// Every opening is a first one.
		"Cache-Control": "no-store",
		...(line.gzip && { "Content-Encoding": "gzip" }),
	});
	await pace(line, body, (part) => response.write(part));
	response.end();
}

function answer(request: IncomingMessage, response: ServerResponse) {
	const url = new URL(request.url ?? "/", "http://measure");
	const [, place, name, ...rest] = url.pathname.split("/");
	if (request.method === "POST" && url.pathname === "/result") {
		let text = "";
		request.on("data", (part) => {
			text += part;
			// A report is small, so what is not one is not read on.
			if (text.length > 100_000) request.destroy();
		});
		request.on("end", () => {
			console.log(text);
			response.writeHead(204).end();
		});
	} else if (request.method === "GET" && url.pathname === "/") {
		const steps = options.steps ? `?steps=${options.steps}` : "";
		response
			.writeHead(302, {
				Location: `/fast/measure.html${url.search || steps}`,
			})
			.end();
	} else {
		const line = lines.get(place);
		if (request.method === "GET" && line && name)
			void serve(response, line, [name, ...rest].join("/"));
		else response.writeHead(404).end();
	}
}

const secure = options.cert && options.key;
const server = secure
	? createSecureServer(
			{
				cert: readFileSync(options.cert as string),
				key: readFileSync(options.key as string),
			},
			answer,
		)
	: createServer(answer);

/** From what size tern-server compresses a message, and how well (`compression.rs`). */
const large = 16 * 1024;
const level = 4;

/** One frame, as RFC 6455 has a server send it: text, or what `gzip` made of it. */
function frame(text: string, gzip: boolean) {
	const plain = Buffer.from(text);
	const packed = gzip && plain.length >= large;
	const body = packed ? gzipSync(plain, { level }) : plain;
	const kind = packed ? 0x82 : 0x81;
	const head =
		body.length < 126
			? Buffer.from([kind, body.length])
			: body.length < 65536
				? Buffer.from([kind, 126, body.length >> 8, body.length & 255])
				: Buffer.alloc(10);
	if (head.length === 10) {
		head.writeUInt8(kind, 0);
		head.writeUInt8(127, 1);
		head.writeBigUInt64BE(BigInt(body.length), 2);
	}
	return Buffer.concat([head, body]);
}

/** Gives the texts a page sends. Its frames are small and whole. */
function reader(text: (text: string) => void, closed: () => void) {
	let held = Buffer.alloc(0);
	return (part: Buffer) => {
		held = Buffer.concat([held, part]);
		while (held.length >= 6) {
			const short = held[1] & 127;
			const start = short === 126 ? 4 : 2;
			if (short === 127) return closed();
			if (held.length < start + 4) return;
			const length = short === 126 ? held.readUInt16BE(2) : short;
			const end = start + 4 + length;
			if (held.length < end) return;
			const mask = held.subarray(start, start + 4);
			const body = held
				.subarray(start + 4, end)
				.map((byte, index) => byte ^ mask[index % 4]);
			const kind = held[0] & 15;
			held = held.subarray(end);
			if (kind === 8) return closed();
			if (kind === 1) text(Buffer.from(body).toString());
		}
	};
}

server.on("upgrade", (request, socket: Duplex) => {
	const url = new URL(request.url ?? "/", "http://measure");
	const [, place, name] = url.pathname.split("/");
	const line = lines.get(place);
	const key = request.headers["sec-websocket-key"];
	if (!line || name !== "ws" || !key) return socket.destroy();
	const accept = createHash("sha1")
		.update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
		.digest("base64");
	socket.write(
		`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
	);
	let timer: ReturnType<typeof setInterval> | undefined;
	const end = () => {
		clearInterval(timer);
		socket.destroy();
	};
	socket.on("close", end);
	socket.on("error", end);
	const gzip = line.gzip && url.searchParams.get("compression") === "gzip";
	// A frame goes out whole before the next one begins.
	let sent = Promise.resolve();
	const send = (message: unknown) => {
		const bytes = frame(JSON.stringify(message), gzip);
		sent = sent.then(() =>
			pace(line, bytes, (part) => {
				if (!socket.destroyed) socket.write(part);
			}),
		);
		return sent;
	};
	socket.on(
		"data",
		reader(async (text) => {
			const message = JSON.parse(text);
			if (message._tag === "Ping") return send({ _tag: "Pong" });
			if (message._tag !== "Request") return;
			const chunk = (values: unknown[]) =>
				send({ _tag: "Chunk", requestId: message.id, values });
			const made = fakeServer(Number(options.threads), Date.now());
			for (const item of beginning(made, 1)) await chunk([item]);
			let sequence = 1;
			timer = setInterval(() => {
				for (let turn = 0; turn < Number(options.changes); turn++) {
					const index = (sequence * 7) % made.threads.length;
					const change = changes[sequence % changes.length];
					const now = Date.now();
					const thread = changed(made.threads[index], change, sequence, now);
					made.threads[index] = thread;
					void chunk([
						{
							kind: "thread.updated",
							sequence: ++sequence,
							location: "active",
							thread,
						},
					]);
				}
			}, 1000);
		}, end),
	);
});

server.listen(Number(options.port), options.host, () => {
	console.error(
		`Open ${secure ? "https" : "http"}://${options.host}:${options.port}/ to measure. Stop with Ctrl-C.`,
	);
});
