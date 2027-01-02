import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { sessionKey, socketUrl } from "../auth";
import { Field } from "../controls/field";
import { ReconnectingRpc, type RpcConnection, type RpcError } from "../rpc";
import { fullShell, shellMethod } from "../shell";
import { locale } from "../status";
import { Desk, load } from "./desk";
import { ThreadList } from "./list";
import { type Words, words } from "./words";
import "../styles.css";

/** Follows the server and has the state decide what of it shows. */
function follow(token: string, failed: (reason: string) => void) {
	let rpc: RpcConnection | undefined;
	const desk = new Desk((call) => {
		if (!rpc) return desk.answer(call);
		// The state names the method and writes what it takes, and reads its result.
		rpc
			.call(call.method as "orchestration.searchThreads", call.input as never)
			.then(
				(result) => desk.answer(call, result),
				(error) => {
					desk.answer(call);
					failed(String(error));
				},
			);
	});
	const client = new ReconnectingRpc(
		(signal) => socketUrl(token, signal),
		(state) => {
			rpc = undefined;
			if (state === "connecting") return desk.ask({ kind: "connecting" });
			desk.ask({ kind: "disconnected", reason: state });
			if (state === "expiredSession" || state === "versionMismatch")
				failed(state);
		},
		(connection, restart, ready) => {
			rpc = connection;
			desk.ask({ kind: "connected" });
			const ended = (error: RpcError | null) => {
				if (error?.kind !== "closed") failed(String(error));
			};
			connection.subscribe(
				"subscribeServerConfig",
				undefined,
				(event) => desk.config(event),
				ended,
			);
			connection.subscribe(
				shellMethod,
				fullShell,
				(item) => {
					if (item.kind === "snapshot-required") return restart();
					desk.shell(item);
					if (item.kind === "synchronized") ready();
				},
				ended,
			);
		},
	);
	return {
		desk,
		stop() {
			client.stop();
			desk.close();
		},
	};
}

function App({ token, text }: { token: string; text: Words }) {
	const [desk, setDesk] = useState<Desk>();
	const [problem, setProblem] = useState<string>();

	useEffect(() => {
		const following = follow(token, setProblem);
		setDesk(following.desk);
		return following.stop;
	}, [token]);

	return (
		<main className="mx-auto max-w-[420px] space-y-2 p-2">
			<Field
				type="search"
				placeholder={text.search}
				aria-label={text.search}
				onChange={(event) =>
					desk?.ask({ kind: "search", query: event.target.value })
				}
			/>
			{problem && <p role="status">{problem}</p>}
			{desk && <ThreadList desk={desk} text={text} />}
		</main>
	);
}

const language = locale(navigator.language);
document.documentElement.lang = language;
const root = document.getElementById("root");
const session = localStorage.getItem(sessionKey);
if (root && session) {
	await load();
	createRoot(root).render(
		<App token={JSON.parse(session).token} text={words[language]} />,
	);
} else if (root) {
	root.textContent = "Connect at / first. This page follows that server.";
}
