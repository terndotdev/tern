import { useEffect, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { sessionKey, socketUrl } from "../auth";
import { Field } from "../controls/field";
import {
	fullShell,
	ReconnectingRpc,
	type RpcConnection,
	type RpcError,
	shellMethod,
} from "../rpc";
import { locale } from "../status";
import { Desk, load, sidebarWords, type Words } from "./desk";
import { ThreadList } from "./list";
import "../styles.css";

/** Follows the server and has the state decide what of it shows. */
function follow(
	token: string,
	korean: boolean,
	failed: (reason: string) => void,
) {
	let rpc: RpcConnection | undefined;
	let begin = () => {};
	const origin = window.location.origin.replace(/^http/, "ws");
	const desk = new Desk(
		{ origin, korean, folded: [] },
		{
			call: (call, answer) => {
				if (!rpc) return answer();
				// The state names the method and writes what it takes, and reads its result.
				rpc
					.call(
						call.method as "orchestration.searchThreads",
						call.input as never,
					)
					.then(answer, (error) => {
						answer();
						failed(String(error));
					});
			},
			pair: () => {},
			fold: () => {},
			again: () => begin(),
		},
	);
	desk.ask({ kind: "signedIn" });
	const client = new ReconnectingRpc(
		(signal) => socketUrl(token, signal),
		(state) => {
			rpc = undefined;
			begin = () => {};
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
			let streams: (() => void)[] = [];
			begin = () => {
				for (const stop of streams) stop();
				streams = [
					connection.subscribe(
						"subscribeServerConfig",
						undefined,
						(event) => desk.config(event),
						ended,
					),
					connection.subscribe(
						shellMethod,
						fullShell,
						(item) => {
							if (item.kind === "snapshot-required") return restart();
							desk.shell(item);
							if (item.kind === "synchronized") ready();
						},
						ended,
					),
				];
			};
			begin();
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

function List({ desk, text }: { desk: Desk; text: Words }) {
	const { rows } = useSyncExternalStore(desk.subscribe, desk.view);
	const [query, setQuery] = useState("");
	return (
		<>
			<Field
				type="search"
				placeholder={text.search}
				aria-label={text.search}
				onChange={({ target }) => {
					setQuery(target.value);
					desk.ask({ kind: "search", query: target.value, composing: false });
				}}
			/>
			<ThreadList
				rows={rows}
				desk={desk}
				text={text}
				searching={query.trim() !== ""}
				picked={() => {}}
			/>
		</>
	);
}

function App({ token, korean }: { token: string; korean: boolean }) {
	const [desk, setDesk] = useState<Desk>();
	const [problem, setProblem] = useState<string>();

	useEffect(() => {
		const following = follow(token, korean, setProblem);
		setDesk(following.desk);
		return following.stop;
	}, [token, korean]);

	return (
		<main className="mx-auto flex h-dvh max-w-[420px] flex-col gap-2 py-2">
			{problem && <p role="status">{problem}</p>}
			{desk && <List desk={desk} text={sidebarWords(korean)} />}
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
		<App token={JSON.parse(session).token} korean={language === "ko"} />,
	);
} else if (root) {
	root.textContent = "Connect at / first. This page follows that server.";
}
