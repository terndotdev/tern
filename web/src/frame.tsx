import {
	ChevronLeft,
	Menu as MenuIcon,
	PanelLeftClose,
	PanelLeftOpen,
} from "lucide-react";
import {
	type KeyboardEvent,
	type PointerEvent,
	type ReactNode,
	useEffect,
	useRef,
	useState,
} from "react";
import { IconButton } from "./controls/button";
import { Menu, type MenuItem } from "./controls/overlays";
import { useKept, useLayout } from "./layout";

/** The desktop's own least width (`tern_sidebar::width::MIN`), where it starts. */
const narrowest = 261;
const widest = 480;

function within(width: number) {
	return Math.min(widest, Math.max(narrowest, Math.round(width) || narrowest));
}

/** The sidebar's right edge, which a drag or the arrow keys move. */
function Edge({
	width,
	resize,
	label,
}: {
	width: number;
	resize: (width: number) => void;
	label: string;
}) {
	function drag(event: PointerEvent<HTMLElement>) {
		const { currentTarget, pointerId, clientX } = event;
		const sidebar = currentTarget.parentElement;
		if (currentTarget.hasPointerCapture(pointerId) && sidebar)
			resize(within(clientX - sidebar.getBoundingClientRect().left));
	}
	function press(event: KeyboardEvent) {
		const widths: Record<string, number> = {
			ArrowLeft: width - 16,
			ArrowRight: width + 16,
			Home: narrowest,
			End: widest,
		};
		const next = widths[event.key];
		if (next === undefined) return;
		event.preventDefault();
		resize(within(next));
	}
	return (
		// biome-ignore lint/a11y/useSemanticElements: an hr takes no focus and no drag
		<div
			role="separator"
			className="edge"
			aria-label={label}
			aria-orientation="vertical"
			aria-valuenow={width}
			aria-valuemin={narrowest}
			aria-valuemax={widest}
			tabIndex={0}
			onPointerDown={(event) =>
				event.currentTarget.setPointerCapture(event.pointerId)
			}
			onPointerMove={drag}
			onDoubleClick={() => resize(narrowest)}
			onKeyDown={press}
		/>
	);
}

export type FrameText = {
	appMenu: string;
	toggleSidebar: string;
	resizeSidebar: string;
	back: string;
	threads: string;
};

/**
 * The window: the top bar, the sidebar with the threads, and the thread on screen. Without
 * one, `place` is the empty view.
 */
export function Frame({
	thread,
	up,
	menu,
	sidebar,
	place,
	state,
	connection,
	children,
	text,
}: {
	/** The thread on screen. */
	thread?: string;
	/** Goes from the thread to the list. */
	up: () => void;
	/** The app's menu, in groups with a line between them. */
	menu: MenuItem[][];
	/** What the sidebar holds. `close` puts it away where it lies over the conversation. */
	sidebar: (close: () => void) => ReactNode;
	/** What the top bar says of the thread. */
	place: ReactNode;
	/** How the thread is doing, where no sidebar says it. */
	state: ReactNode;
	/** How the connection is while something is wrong, where no sidebar says it. */
	connection: ReactNode;
	children: ReactNode;
	text: FrameText;
}) {
	const layout = useLayout();
	const [kept, keep] = useKept("tern.web.sidebar-width", "");
	const [hidden, setHidden] = useKept("tern.web.sidebar-hidden", "");
	const [over, setOver] = useState(!thread);
	const width = within(Number(kept));
	const shown = { wide: !hidden, between: over, phone: !thread }[layout];
	const drawer = layout === "between" && shown;
	const main = useRef<HTMLElement>(null);
	const side = useRef<HTMLDivElement>(null);
	const before = useRef(thread);

	// With no thread to show, the list is what the user wants to see.
	useEffect(() => setOver(!thread), [thread]);

	// The row or button the user pressed may be out of sight now, and the keyboard with it.
	useEffect(() => {
		const left = before.current;
		before.current = thread;
		if (left === thread || layout === "wide") return;
		if (thread) main.current?.focus();
		else {
			const row = [
				...(side.current?.querySelectorAll<HTMLElement>("[data-thread]") ?? []),
			].find((row) => row.dataset.thread === left);
			(row ?? side.current)?.focus();
		}
	}, [thread, layout]);

	useEffect(() => {
		if (!drawer || !thread) return;
		function close(event: globalThis.KeyboardEvent) {
			// A menu or dialog over the sidebar takes Escape first. This asks before it does, and
			// a tooltip, which takes it too, leaves it to both.
			if (event.key === "Escape" && !document.querySelector(".menu, .dialog"))
				setOver(false);
		}
		window.addEventListener("keydown", close, true);
		return () => window.removeEventListener("keydown", close, true);
	}, [drawer, thread]);

	function toggle() {
		if (layout === "wide") setHidden(hidden ? "" : "1");
		else setOver(!over);
	}

	const phone = layout === "phone";
	return (
		<div
			className="frame"
			data-layout={layout}
			data-sidebar={!shown ? "away" : drawer ? "over" : "beside"}
			style={{ "--sidebar-width": `${width}px` } as React.CSSProperties}
		>
			<header className="top-bar">
				<div className="lead">
					{phone && thread ? (
						<IconButton
							icon={ChevronLeft}
							size={24}
							label={text.back}
							onClick={up}
						/>
					) : (
						<>
							<Menu
								trigger={<IconButton icon={MenuIcon} label={text.appMenu} />}
								className="app-menu"
								groups={menu}
							/>
							{!phone && (
								<IconButton
									icon={shown ? PanelLeftClose : PanelLeftOpen}
									label={text.toggleSidebar}
									aria-expanded={shown}
									onClick={toggle}
								/>
							)}
							<span className="wordmark">tern</span>
						</>
					)}
				</div>
				{thread ? place : <h1 className="unseen">{text.threads}</h1>}
				{!(layout === "wide" && shown) && thread && state}
			</header>
			<div className="under-bar">
				{/*
				 * It stays there while hidden, and as a phone turns, so its scroll does too. A phone
				 * shows it in place of the conversation, so it is the page's main part there.
				 */}
				{/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: both roles take a name */}
				<div
					ref={side}
					role={phone ? "main" : "complementary"}
					className="sidebar"
					tabIndex={-1}
					aria-label={text.threads}
				>
					{sidebar(() => setOver(false))}
					{layout === "wide" && (
						<Edge
							width={width}
							label={text.resizeSidebar}
							resize={(next) => keep(String(next))}
						/>
					)}
				</div>
				{drawer && (
					// biome-ignore lint/a11y/noStaticElementInteractions lint/a11y/useKeyWithClickEvents: Escape and the button do the same
					<div className="behind-sidebar" onClick={() => setOver(false)} />
				)}
				{!(phone && !thread) && (
					<main ref={main} className="main" tabIndex={-1} inert={drawer}>
						{!shown && connection}
						{children}
					</main>
				)}
			</div>
		</div>
	);
}
