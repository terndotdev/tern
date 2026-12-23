import { useCallback, useEffect, useRef, useState } from "react";
import {
	ConnectionError,
	type ConnectionIssue,
	pair,
	sessionKey,
	socketUrl,
	takePairingCode,
} from "./auth";
import { ReconnectingRpc } from "./rpc";
import { fullShell, Shell, type ShellRows, shellMethod } from "./shell";

type Status = "connecting" | "offline" | "live" | ConnectionIssue;

function readSession() {
	try {
		return { token: localStorage.getItem(sessionKey), error: null };
	} catch {
		return { token: null, error: "storageUnavailable" as const };
	}
}

export function useSession(linkCode: string | null) {
	const [session, setSession] = useState(() => {
		const saved = readSession();
		return linkCode === null ? saved : { ...saved, token: null };
	});
	const [pairing, setPairing] = useState(false);
	const [status, setStatus] = useState<Status>("connecting");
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
				if (state === "expiredSession") {
					setRows(undefined);
					try {
						if (localStorage.getItem(sessionKey) === token)
							localStorage.removeItem(sessionKey);
						setSession({ token: null, error: null });
						setStatus("expiredSession");
					} catch {
						setSession({ token: null, error: "storageUnavailable" });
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
							setStatus("live");
						} else if (shell.apply(item) && synchronized) {
							setRows(shell.groups());
						}
					},
					(error) => {
						if (!active || error?.kind === "closed") return;
						client.stop();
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
			setSession(readSession());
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
			const previous = readSession();
			if (previous.error) throw new ConnectionError(previous.error);
			const token = await pair(code, request.signal);
			if (request.signal.aborted) return;
			try {
				// Another tab may have signed out before its storage event reaches us.
				if (localStorage.getItem(sessionKey) !== previous.token) return;
				localStorage.setItem(sessionKey, token);
			} catch {
				throw new ConnectionError("storageUnavailable");
			}
			transport.current?.stop();
			setRows(undefined);
			setSession({ token, error: null });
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
			localStorage.removeItem(sessionKey);
			setSession({ token: null, error: null });
		} catch {
			setSession({ token: null, error: "storageUnavailable" });
		}
	}

	function retry() {
		if (status === "offline") transport.current?.retryNow();
		else setSession((current) => ({ ...current }));
	}

	return {
		signedIn: Boolean(session.token),
		pairing,
		status: session.error ?? status,
		rows,
		connect,
		signOut,
		retry,
	};
}
