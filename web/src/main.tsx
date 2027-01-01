import { createRoot } from "react-dom/client";
import { addressOf, placeAt } from "./address";
import { App } from "./app";
import { takePairingCode } from "./auth";
import { startPwa } from "./pwa";
import { locale, messages } from "./status";
import { threadText } from "./thread-text";
import "./theme.css";
import "./controls/controls.css";
import "./frame.css";
import "./sidebar.css";
import "./thread.css";

const linkCode = takePairingCode(new URL(window.location.href), window.history);
// What is left of a pairing link or a mistyped address shows the list, and says so.
history.replaceState(history.state, "", addressOf(placeAt(location.pathname)));

const language = locale(navigator.language);
document.documentElement.lang = language;

startPwa();

const root = document.getElementById("root");
if (root) {
	createRoot(root).render(
		<App
			linkCode={linkCode}
			text={messages[language]}
			threadText={threadText[language]}
		/>,
	);
}
