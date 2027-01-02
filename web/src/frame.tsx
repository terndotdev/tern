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
import { cx } from "./controls/classes";
import { Menu, type MenuItem } from "./controls/overlays";
import { useKept, useLayout } from "./layout";

/** The desktop's own least width (`tern_sidebar::width::MIN`), where it starts. */
const narrowest = 261;
const widest = 480;

function within(width: number) {
	return Math.min(widest, Math.max(narrowest, Math.round(width) || narrowest));
}

/** A menu or a dialog, by the roles Base UI gives them. */
const overSidebar = "[role=menu], [role=dialog], [role=alertdialog]";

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
			className="absolute inset-y-0 -right-1 z-1 w-2 cursor-col-resize touch-none outline-none after:absolute after:inset-x-[3px] after:inset-y-0 hover:after:bg-ring focus-visible:after:bg-ring active:after:bg-ring"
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

/** Where the sidebar is. The bar stays over it where it lies `over` the conversation. */
const places = {
	beside: cx(
		"relative w-(--sidebar-width) shrink-0 border-r border-sidebar-border phone:w-full phone:border-r-0",
	),
	over: cx(
		"fixed top-(--frame-top,0) bottom-0 left-0 z-2 w-[calc(20rem+var(--spacing-safe-left))] border-r border-sidebar-border pt-top-bar pl-safe-left shadow-drawer before:absolute before:inset-x-0 before:top-0 before:h-top-bar before:border-b before:border-title-bar-border before:bg-title-bar",
	),
	away: cx("invisible absolute w-(--sidebar-width) phone:w-full"),
};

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
			if (event.key === "Escape" && !document.querySelector(overSidebar))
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
			// A finger on the bar or the composer would pull the page, which has no more to show.
			className="fixed inset-x-0 top-(--frame-top,0) flex h-(--frame-height,100dvh) touch-pinch-zoom flex-col pr-safe-right pl-safe-left"
			style={{ "--sidebar-width": `${width}px` } as React.CSSProperties}
		>
			{/* On its side, a phone with its keyboard up has room for the composer alone. */}
			<header className="flex h-top-bar shrink-0 items-center border-b border-title-bar-border bg-title-bar pt-safe-top keyboard-tight:hidden">
				<div
					className={cx(
						"flex shrink-0 items-center gap-1 self-stretch pr-2 pl-3 phone:pl-1",
						layout === "wide" &&
							shown &&
							"w-(--sidebar-width) border-r border-sidebar-border",
						drawer && "z-3",
					)}
				>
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
								trigger={
									<IconButton
										look="small"
										icon={MenuIcon}
										label={text.appMenu}
									/>
								}
								className="w-[13rem]"
								groups={menu}
							/>
							{!phone && (
								<IconButton
									look="small"
									icon={shown ? PanelLeftClose : PanelLeftOpen}
									label={text.toggleSidebar}
									aria-expanded={shown}
									onClick={toggle}
								/>
							)}
							<span className="letters-middle font-semibold phone:text-lg">
								tern
							</span>
						</>
					)}
				</div>
				{thread ? place : <h1 className="sr-only">{text.threads}</h1>}
				{!(layout === "wide" && shown) && thread && state}
			</header>
			<div className="flex min-h-0 flex-1">
				{/*
				 * It stays there while hidden, and as a phone turns, so its scroll does too. A phone
				 * shows it in place of the conversation, so it is the page's main part there.
				 */}
				{/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: both roles take a name */}
				<div
					ref={side}
					role={phone ? "main" : "complementary"}
					className={cx(
						"flex flex-col bg-sidebar text-sidebar-foreground outline-none",
						places[!shown ? "away" : drawer ? "over" : "beside"],
					)}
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
					<div
						className="fixed inset-0 z-1 bg-overlay"
						onClick={() => setOver(false)}
					/>
				)}
				{!(phone && !thread) && (
					<main
						ref={main}
						className="flex min-w-0 flex-1 flex-col outline-none"
						tabIndex={-1}
						inert={drawer}
					>
						{!shown && connection}
						{children}
					</main>
				)}
			</div>
		</div>
	);
}
