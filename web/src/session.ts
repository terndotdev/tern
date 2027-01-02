import { useCallback, useEffect, useRef, useState } from "react";
import {
	ConnectionError,
	type ConnectionIssue,
	endSession,
	pair,
	sessionKey,
	socketUrl,
	takePairingCode,
} from "./auth";
import { allowShellCache, forgetShellCache } from "./pwa";
import {
	fullShell,
	ReconnectingRpc,
	type RpcConnection,
	shellMethod,
} from "./rpc";
import { Shell, type ShellRows } from "./shell";

type Status = "connecting" | "offline" | "live" | ConnectionIssue;

function readSession() {
	try {
		const stored = localStorage.getItem(sessionKey);
		if (stored?.startsWith("{")) {
			const saved = JSON.parse(stored);
			return {
				stored,
				token: typeof saved?.token === "string" ? saved.token : null,
				canOperate: saved?.canOperate === true,
				error: null,
			};
		}
		// Older builds stored only a token and requested read access.
		return { stored, token: stored, canOperate: false, error: null };
	} catch {
		return {
			stored: null,
			token: null,
			canOperate: false,
			error: "storageUnavailable" as const,
		};
	}
}

/**
 * Forgets the session in this browser at once, and has the server end it. Nothing waits for
 * the server or reads its answer, so a late one cannot touch a session paired meanwhile.
 */
export function forgetSession(token: string | null) {
	if (token) void endSession(token);
	forgetShellCache();
	localStorage.removeItem(sessionKey);
}

/** Has the server end a session it granted but this browser did not keep. */
function endUnused(token: string) {
	if (readSession().token !== token) void endSession(token);
}

/**
 * Trades `code` for a session and stores it. The server is then asked to end the session it
 * replaces, which nobody could sign out of any more. Null when `signal` ended the pairing or
 * another tab changed the stored session meanwhile: that one stays, and the new one is ended.
 */
export async function pairAnew(code: string, signal: AbortSignal) {
	const previous = readSession();
	if (previous.error) throw new ConnectionError(previous.error);
	const grant = await pair(code, signal);
	const stored = JSON.stringify(grant);
	try {
		// Another tab may have signed out before its storage event reaches us.
		if (
			signal.aborted ||
			localStorage.getItem(sessionKey) !== previous.stored
		) {
			endUnused(grant.token);
			return null;
		}
		localStorage.setItem(sessionKey, stored);
		allowShellCache();
	} catch {
		endUnused(grant.token);
		throw new ConnectionError("storageUnavailable");
	}
	if (previous.token && previous.token !== grant.token)
		void endSession(previous.token);
	return { ...grant, stored, error: null };
}

const signedOut = { stored: null, token: null, canOperate: false, error: null };

export function useSession(linkCode: string | null) {
	const [session, setSession] = useState(() => {
		const saved = readSession();
		return linkCode === null ? saved : { ...saved, token: null };
	});
	const [pairing, setPairing] = useState(false);
	const [status, setStatus] = useState<Status>("connecting");
	const [rpc, setRpc] = useState<RpcConnection>();
	const [rows, setRows] = useState<ShellRows>();
	const exchange = useRef<AbortController>(null);
	const transport = useRef<ReconnectingRpc>(null);

	useEffect(() => {
		if (!session.token) return;
		const token = session.token;
		let active = true;
		const client = new ReconnectingRpc(
			(signal) => socketUrl(token, signal),
			(state) => {
				if (!active) return;
				setRpc(undefined);
				if (state === "expiredSession") {
					setRows(undefined);
					try {
						if (localStorage.getItem(sessionKey) === session.stored) {
							forgetShellCache();
							localStorage.removeItem(sessionKey);
						}
						setSession(signedOut);
						setStatus("expiredSession");
					} catch {
						setSession({ ...signedOut, error: "storageUnavailable" });
					}
				} else {
					if (state === "versionMismatch") setRows(undefined);
					setStatus(state);
				}
			},
			(rpc, restart, ready) => {
				const shell = new Shell();
				let synchronized = false;
				rpc.subscribe(
					shellMethod,
					fullShell,
					(item) => {
						if (!active) return;
						if (item.kind === "snapshot-required") {
							restart();
						} else if (item.kind === "synchronized") {
							synchronized = true;
							ready();
							setRows(shell.groups());
							setRpc(rpc);
							setStatus("live");
						} else if (shell.apply(item) && synchronized) {
							setRows(shell.groups());
						}
					},
					(error) => {
						if (!active || error?.kind === "closed") return;
						client.stop();
						setRpc(undefined);
						setStatus("shellUnavailable");
					},
				);
			},
		);
		transport.current = client;
		return () => {
			active = false;
			client.stop();
		};
	}, [session]);

	useEffect(() => {
		const sync = (event: StorageEvent) => {
			if (
				event.storageArea !== localStorage ||
				(event.key !== sessionKey && event.key !== null)
			)
				return;
			exchange.current?.abort();
			transport.current?.stop();
			setPairing(false);
			setRows(undefined);
			setStatus("connecting");
			const saved = readSession();
			if (!saved.token) forgetShellCache();
			setSession(saved);
		};
		window.addEventListener("storage", sync);
		return () => window.removeEventListener("storage", sync);
	}, []);

	const connect = useCallback(async (code: string) => {
		exchange.current?.abort();
		const request = new AbortController();
		exchange.current = request;
		setPairing(true);
		setStatus("connecting");
		try {
			const paired = await pairAnew(code, request.signal);
			if (!paired) return;
			transport.current?.stop();
			setRows(undefined);
			setSession(paired);
		} catch (error) {
			if (request.signal.aborted) return;
			setStatus(error instanceof ConnectionError ? error.issue : "refused");
		} finally {
			if (!request.signal.aborted) setPairing(false);
		}
	}, []);

	useEffect(() => {
		function openLink(code: string | null) {
			if (code) void connect(code);
			else if (code === "") setStatus("expiredCode");
		}
		const hashChanged = () =>
			openLink(takePairingCode(new URL(window.location.href), window.history));
		openLink(linkCode);
		window.addEventListener("hashchange", hashChanged);
		return () => {
			window.removeEventListener("hashchange", hashChanged);
			exchange.current?.abort();
		};
	}, [connect, linkCode]);

	function signOut() {
		exchange.current?.abort();
		transport.current?.stop();
		setPairing(false);
		setRows(undefined);
		setStatus("connecting");
		try {
			forgetSession(session.token);
			setSession(signedOut);
		} catch {
			setSession({ ...signedOut, error: "storageUnavailable" });
		}
	}

	function retry() {
		if (status === "offline") transport.current?.retryNow();
		else setSession((current) => ({ ...current }));
	}

	return {
		signedIn: Boolean(session.token),
		token: session.token,
		canOperate: session.canOperate,
		rpc: status === "live" ? rpc : undefined,
		pairing,
		status: session.error ?? status,
		rows,
		connect,
		signOut,
		retry,
	};
}
