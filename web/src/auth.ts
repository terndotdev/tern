import {
	ORCHESTRATION_PROTOCOL_VERSION,
	type thread$ThreadHistoryPage,
} from "./protocol/generated";
import { isServer } from "./status";

export type ConnectionIssue =
	| "unavailable"
	| "refused"
	| "expiredCode"
	| "limited"
	| "expiredSession"
	| "versionMismatch"
	| "storageUnavailable"
	| "shellUnavailable";

export class ConnectionError extends Error {
	constructor(readonly issue: ConnectionIssue) {
		super(issue);
	}
}

export const sessionKey = "tern.web.session";

export function takePairingCode(
	location: URL,
	history: Pick<History, "replaceState">,
) {
	const fragment = new URLSearchParams(location.hash.slice(1));
	const query = location.pathname === "/pair" ? location.searchParams : null;
	if (!fragment.has("token") && !query?.has("token")) return null;
	const code = fragment.get("token")?.trim() || query?.get("token")?.trim();
	fragment.delete("token");
	query?.delete("token");
	location.hash = fragment.toString();
	history.replaceState(
		null,
		"",
		location.pathname + location.search + location.hash,
	);
	return code || "";
}

export async function browserFetch(
	path: string,
	signal: AbortSignal,
	init?: RequestInit,
) {
	try {
		return await fetch(path, {
			...init,
			signal: AbortSignal.any([signal, AbortSignal.timeout(6000)]),
			cache: "no-store",
			credentials: "omit",
			redirect: "error",
		});
	} catch {
		throw new ConnectionError("unavailable");
	}
}

export async function checkVersion(signal: AbortSignal) {
	const response = await browserFetch("/.well-known/tern/environment", signal);
	const descriptor: unknown = response.ok
		? await response.json().catch(() => null)
		: null;
	if (!isServer(descriptor)) throw new ConnectionError("unavailable");
	if (
		!("orchestrationProtocolVersion" in descriptor) ||
		descriptor.orchestrationProtocolVersion !== ORCHESTRATION_PROTOCOL_VERSION
	) {
		throw new ConnectionError("versionMismatch");
	}
}

export async function pair(code: string, signal: AbortSignal) {
	await checkVersion(signal);
	const response = await browserFetch("/oauth/token", signal, {
		method: "POST",
		body: new URLSearchParams({
			grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
			subject_token: code,
			subject_token_type:
				"urn:tern:params:oauth:token-type:environment-bootstrap",
			requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
			scope: "orchestration:read orchestration:operate",
			client_label: "tern Web",
		}),
	});
	if (response.status === 401) throw new ConnectionError("expiredCode");
	if (response.status === 429) throw new ConnectionError("limited");
	if (response.status >= 500) throw new ConnectionError("unavailable");
	const data = response.ok ? await response.json().catch(() => null) : null;
	if (
		data?.token_type !== "Bearer" ||
		!data.access_token ||
		typeof data.access_token !== "string"
	) {
		throw new ConnectionError("refused");
	}
	return {
		token: data.access_token as string,
		canOperate:
			typeof data.scope === "string" &&
			data.scope.split(" ").includes("orchestration:operate"),
	};
}

/**
 * Asks the server to end the session of `token`. It never fails: a session the server
 * cannot be told about lasts there until it expires or is revoked on the computer.
 */
export async function endSession(token: string) {
	try {
		await browserFetch(
			"/api/auth/session/revoke",
			new AbortController().signal,
			{
				method: "POST",
				headers: { Authorization: `Bearer ${token}` },
				// The page may be closed right after.
				keepalive: true,
			},
		);
	} catch {
		// Signing out or pairing anew in this browser does not depend on the server.
	}
}

export async function socketUrl(token: string, signal: AbortSignal) {
	await checkVersion(signal);
	const response = await browserFetch(
		"/api/auth/websocket-ticket/rpc",
		signal,
		{
			method: "POST",
			headers: { Authorization: `Bearer ${token}` },
		},
	);
	if (response.status === 401 || response.status === 403) {
		throw new ConnectionError("expiredSession");
	}
	const data = response.ok ? await response.json().catch(() => null) : null;
	if (typeof data?.ticket !== "string" || !data.ticket)
		throw new ConnectionError("unavailable");
	const url = new URL("/ws", window.location.origin);
	url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
	url.searchParams.set(
		"orchestrationProtocol",
		String(ORCHESTRATION_PROTOCOL_VERSION),
	);
	url.searchParams.set("wsTicket", data.ticket);
	return url;
}

/** Fetches the rows of a conversation that are before those the page has. */
export async function earlierRows(
	thread: string,
	cursor: string,
	token: string,
	signal: AbortSignal,
): Promise<thread$ThreadHistoryPage> {
	const response = await browserFetch(
		`/api/orchestration/threads/${encodeURIComponent(thread)}/history?cursor=${encodeURIComponent(cursor)}`,
		signal,
		{
			headers: {
				Authorization: `Bearer ${token}`,
				"x-tern-orchestration-protocol": String(ORCHESTRATION_PROTOCOL_VERSION),
			},
		},
	);
	if (!response.ok) throw new Error(`The server answered ${response.status}.`);
	return response.json();
}
