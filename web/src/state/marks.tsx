import { Bot, Check, Loader, MessageSquareDashed } from "lucide-react";
import type { CSSProperties } from "react";
import antigravity from "../../../crates/providers-view/assets/providers/antigravity.png";
import claude from "../../../crates/providers-view/assets/providers/claude.svg";
import codex from "../../../crates/providers-view/assets/providers/openai.svg";
import { cx } from "../controls/classes";
import { Dot } from "../controls/dot";
import type {
	wire$Badge as Badge,
	wire$Mark as Mark,
	wire$Said as Said,
} from "./generated";

/** `small` is for the top bar, as on the desktop. */
export function ProjectBadge({
	badge,
	small = false,
}: {
	badge: Badge;
	small?: boolean;
}) {
	if (badge.kind === "noProject")
		return (
			<MessageSquareDashed
				size={small ? 14 : 16}
				className="text-muted-foreground"
			/>
		);
	const color = `light-dark(${badge.light}, ${badge.dark})`;
	return (
		<span
			className={cx(
				"shrink-0 bg-current/14 text-center font-mono font-bold",
				small
					? "size-3.5 rounded-[3.5px] text-[7.21875px] leading-3.5"
					: "size-4 rounded-sm text-[8.25px] leading-4",
			)}
			style={{ color }}
			aria-hidden="true"
			data-faint
		>
			{badge.text}
		</span>
	);
}

/** The mark of an agent, as `provider_icon` in crates/providers-view/src/usage.rs. */
export function AgentMark({ mark }: { mark: Mark }) {
	switch (mark) {
		case "codex":
		case "claude": {
			const image = `url("${mark === "codex" ? codex : claude}")`;
			return (
				<span
					className={cx(
						"size-3 mask-(--mark) mask-contain mask-center mask-no-repeat",
						mark === "claude" ? "bg-claude-mark" : "bg-foreground",
					)}
					style={{ "--mark": image } as CSSProperties}
				/>
			);
		}
		case "google":
			return <img width={12} height={12} src={antigravity} alt="" />;
		case "other":
			return <Bot size={12} />;
	}
}

const colors = {
	working: "info",
	settingUp: "info",
	input: "info",
	approval: "warning",
	limited: "warning",
	failed: "danger",
	done: "success",
	waiting: undefined,
} as const;
const wordColors = {
	info: cx("text-info"),
	warning: cx("text-warning"),
	danger: cx("text-danger"),
	success: cx("text-success"),
};

/** How a thread is doing, as `time_chip` in crates/sidebar-view/src/card.rs. */
export function ThreadStatus({
	said: { status, words },
	className,
}: {
	said: Said;
	/** Only places it. */
	className?: string;
}) {
	const color = colors[status];
	return (
		<span
			className={cx(
				"inline-flex shrink-0 items-center gap-1 text-xs tabular-nums",
				color ? wordColors[color] : "text-muted-foreground",
				className,
			)}
			data-faint
		>
			{status === "working" || status === "settingUp" ? (
				<Loader size={12} className="motion-safe:animate-spin" />
			) : status === "done" ? (
				<Check size={12} />
			) : (
				color && <Dot color={color} />
			)}
			{words}
		</span>
	);
}
