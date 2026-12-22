import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import dark from "../../assets/icons/tern-dark.svg";
import light from "../../assets/icons/tern-light.svg";
import { isServer, locale, messages } from "./status";
import "./style.css";

const language = locale(navigator.language);
document.documentElement.lang = language;
const text = messages[language];

function App() {
	const [status, setStatus] = useState<
		"checking" | "available" | "unavailable"
	>("checking");

	useEffect(() => {
		if (status !== "checking") return;
		const request = new AbortController();
		async function check() {
			try {
				const response = await fetch("/.well-known/tern/environment", {
					signal: AbortSignal.any([request.signal, AbortSignal.timeout(6000)]),
					cache: "no-store",
					credentials: "omit",
				});
				const found = response.ok && isServer(await response.json());
				if (!request.signal.aborted)
					setStatus(found ? "available" : "unavailable");
			} catch {
				if (!request.signal.aborted) setStatus("unavailable");
			}
		}
		void check();
		return () => request.abort();
	}, [status]);

	return (
		<main>
			<picture>
				<source media="(prefers-color-scheme: dark)" srcSet={dark} />
				<img width="84" height="84" src={light} alt="" />
			</picture>
			<h1>tern</h1>
			<p role="status">{text[status]}</p>
			{status === "unavailable" && (
				<button type="button" onClick={() => setStatus("checking")}>
					{text.retry}
				</button>
			)}
		</main>
	);
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
