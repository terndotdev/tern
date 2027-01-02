import { createRoot } from "react-dom/client";
import { addressOf, placeAt } from "./address";
import { App } from "./app";
import { takePairingCode } from "./auth";
import { startPwa } from "./pwa";
import { Session } from "./session";
import { Starting } from "./starting";
import { load, sidebarWords } from "./state/desk";
import { locale, messages } from "./status";
import { threadText } from "./thread-text";
import "./styles.css";

const linkCode = takePairingCode(new URL(window.location.href), window.history);
// What is left of a pairing link or a mistyped address shows the list, and says so.
history.replaceState(history.state, "", addressOf(placeAt(location.pathname)));

const language = locale(navigator.language);
document.documentElement.lang = language;
const text = messages[language];

const element = document.getElementById("root");
if (element) {
	const root = createRoot(element);
	root.render(<Starting text={text} />);
	// The screens are drawn from the desktop's rules, so none shows without them.
	load()
		.then(() => {
			const korean = language === "ko";
			const session = new Session(korean);
			session.start(linkCode);
			root.render(
				<App
					session={session}
					text={text}
					words={sidebarWords(korean)}
					threadText={threadText[language]}
				/>,
			);
		})
		.catch((error) => {
			console.error("tern's rules did not load:", error);
			root.render(<Starting text={text} failed />);
		})
		// It stores the module too, which the browser has by now and does not get twice.
		.finally(startPwa);
}
