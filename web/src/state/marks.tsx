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

export function ProjectBadge({ badge }: { badge: Badge }) {
	if (badge.kind === "noProject")
		return <MessageSquareDashed size={16} className="text-muted-foreground" />;
	const color = `light-dark(${badge.light}, ${badge.dark})`;
	return (
		<span
			className="size-4 shrink-0 rounded-sm bg-current/14 text-center font-mono text-[8.25px] leading-4 font-bold"
			style={{ color }}
			aria-hidden="true"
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
export function ThreadStatus({ said: { status, words } }: { said: Said }) {
	const color = colors[status];
	return (
		<span
			className={cx(
				"inline-flex shrink-0 items-center gap-1 text-xs tabular-nums",
				color ? wordColors[color] : "text-muted-foreground",
			)}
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
