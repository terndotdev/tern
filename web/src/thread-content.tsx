import {
	Brain,
	ChevronRight,
	Globe,
	ListChecks,
	LoaderCircle,
	type LucideIcon,
	Search,
	SquarePen,
	Terminal,
	Wrench,
} from "lucide-react";
import { memo, useEffect, useState } from "react";
import Markdown, { defaultUrlTransform } from "react-markdown";
import { cx } from "./controls/classes";
import { CodeBlock } from "./controls/code-block";
import { Problem } from "./controls/problem";
import type {
	thread$ProjectedTurnItem,
	thread$TurnItem,
} from "./protocol/generated";
import type { RpcConnection } from "./rpc";
import { contentItem, record } from "./thread";
import type { ThreadText } from "./thread-text";

function assetUrl(src: string) {
	try {
		const url = new URL(src, location.origin);
		if (
			url.origin === location.origin &&
			url.pathname.startsWith("/api/assets/")
		) {
			return url.pathname + url.search;
		}
	} catch {
		// A malformed URL cannot identify a server asset.
	}
	return "";
}

const picture = cx("max-h-[20rem] max-w-full rounded-lg object-contain");

/** `className` is for the bubble it may be in. What its elements look like is in styles.css. */
export function MessageMarkdown({
	text,
	className,
}: {
	text: string;
	className?: string;
}) {
	return (
		<div className={cx("markdown", className)}>
			<Markdown
				urlTransform={(url, key) =>
					key === "src" ? assetUrl(url) : defaultUrlTransform(url)
				}
				components={{
					a: ({ node: _node, ...props }) => (
						<a {...props} target="_blank" rel="noopener noreferrer" />
					),
					img: ({ src, alt }) =>
						src ? (
							<img
								className={cx(picture, "inline align-baseline")}
								src={src}
								alt={alt ?? ""}
								loading="lazy"
								referrerPolicy="no-referrer"
							/>
						) : (
							<span>{alt}</span>
						),
					pre: ({ node: _node, ...props }) => <CodeBlock {...props} />,
				}}
			>
				{text}
			</Markdown>
		</div>
	);
}

function AttachmentImage({
	attachment,
	rpc,
}: {
	attachment: unknown;
	rpc?: RpcConnection;
}) {
	const [src, setSrc] = useState("");
	const image =
		record(attachment) &&
		(attachment.type === "image" ||
			(typeof attachment.mimeType === "string" &&
				attachment.mimeType.startsWith("image/")));
	const id = image && typeof attachment.id === "string" ? attachment.id : null;
	const name =
		image && typeof attachment.name === "string" ? attachment.name : "";
	useEffect(() => {
		if (!rpc || !id) return;
		let active = true;
		void rpc
			.call("assets.createUrl", {
				resource: {
					_tag: "attachment",
					attachmentId: id,
					disposition: "inline",
				},
			})
			.then((result) => {
				if (active) setSrc(assetUrl(result.relativeUrl));
			})
			.catch(() => {});
		return () => {
			active = false;
		};
	}, [id, rpc]);
	return src ? (
		<img className={picture} src={src} alt={name} loading="lazy" />
	) : name ? (
		<span>{name}</span>
	) : null;
}

function ToolOutput({
	item,
	rpc,
	text,
}: {
	item: thread$TurnItem;
	rpc?: RpcConnection;
	text: ThreadText;
}) {
	const [detail, setDetail] = useState<thread$TurnItem>();
	const [failed, setFailed] = useState(false);
	const [stream, setStream] = useState<{ text: string; truncated: boolean }>();
	const omitted =
		("outputOmitted" in item && item.outputOmitted) ||
		item.type === "file_change";
	const running =
		item.type === "command_execution" && item.status === "running";
	const { threadId, id: itemId } = item;

	useEffect(() => {
		if (!rpc) return;
		if (running) {
			return rpc.subscribe(
				"orchestration.subscribeCommandOutput",
				{ threadId, itemId },
				(frame) => {
					setStream((previous) => {
						const output =
							(frame.kind === "append" ? (previous?.text ?? "") : "") +
							frame.text;
						return {
							text: output.slice(-200_000),
							truncated:
								output.length > 200_000 ||
								frame.truncated ||
								(frame.kind === "append" && Boolean(previous?.truncated)),
						};
					});
				},
				(error) => {
					if (error && error.kind !== "closed") setFailed(true);
				},
			);
		}
		if (!omitted) return;
		let active = true;
		void rpc
			.call("orchestration.getTurnItem", { threadId, itemId })
			.then(({ item: whole }) => {
				if (!active) return;
				if (whole) setDetail(whole);
				else setFailed(true);
			})
			.catch(() => {
				if (active) setFailed(true);
			});
		return () => {
			active = false;
		};
	}, [threadId, itemId, rpc, running, omitted]);

	const body = contentItem(detail ?? item);
	const output =
		body.type === "command_execution"
			? ((running ? stream?.text : undefined) ?? body.output)
			: body.type === "file_change"
				? body.diffStr
				: body.type === "dynamic_tool"
					? JSON.stringify(body.output ?? body.input, null, 2)
					: body.type === "reasoning"
						? body.text
						: body.type === "approval_request"
							? [body.prompt, body.reason].filter(Boolean).join("\n")
							: body.type === "todo_list"
								? body.steps.map((step) => step.text).join("\n")
								: body.type === "file_search" || body.type === "web_search"
									? JSON.stringify(body.results, null, 2)
									: null;
	return (
		<div className={cx(underStepClass, "pt-1 pb-3")}>
			{failed && <Problem>{text.outputError}</Problem>}
			{omitted && !running && !detail && !failed && rpc && (
				<p>{text.loading}</p>
			)}
			{running && stream?.truncated && <p>{text.clipped}</p>}
			{body.type === "command_execution" && <CodeBlock>{body.input}</CodeBlock>}
			{output && <CodeBlock>{output}</CodeBlock>}
		</div>
	);
}

/** A row of the conversation, for what the agent and the user say, do and ask. */
export const rowClass = cx("column leading-relaxed wrap-anywhere");

/** What the agent does or asks: an icon in a slot of 24px, then the words. */
export const stepClass = cx(
	"flex min-h-[max(1.75rem,0.8*var(--spacing-row))] gap-1.5 p-0.5",
);

/** What is under the words of a step. */
export const underStepClass = cx("ml-8 grid gap-2");

const aside = cx(rowClass, "py-2 text-muted-foreground");

const stepIcons: Record<string, LucideIcon> = {
	command_execution: Terminal,
	file_change: SquarePen,
	file_search: Search,
	web_search: Globe,
	reasoning: Brain,
	todo_list: ListChecks,
};

export const ConversationRow = memo(function ConversationRow({
	row,
	rpc,
	text,
}: {
	row: thread$ProjectedTurnItem;
	rpc?: RpcConnection;
	text: ThreadText;
}) {
	const [open, setOpen] = useState(false);
	const item = contentItem(row.item);
	switch (item.type) {
		case "user_message":
		case "assistant_message": {
			const user = item.type === "user_message";
			return (
				<article
					className={cx(
						rowClass,
						user
							? "grid justify-items-end gap-2 pt-3 pb-5"
							: "py-2 text-foreground/90",
					)}
					aria-label={user ? text.you : text.agent}
				>
					<MessageMarkdown
						text={item.text}
						className={
							user
								? "max-w-[80%] rounded-2xl bg-surface-message p-3"
								: undefined
						}
					/>
					{user &&
						item.attachments?.map((attachment, index) => (
							<AttachmentImage
								key={
									record(attachment) && typeof attachment.id === "string"
										? attachment.id
										: index
								}
								attachment={attachment}
								rpc={rpc}
							/>
						))}
				</article>
			);
		}
		case "proposed_plan":
			return (
				<article className={cx(rowClass, "py-2")}>
					<div className="rounded-2xl border border-border p-4">
						<h2 className="mb-2 flex items-center gap-2 text-xs text-muted-foreground">
							<ListChecks size={14} />
							{text.plan}
						</h2>
						<MessageMarkdown text={item.markdown} />
					</div>
				</article>
			);
		case "system_notice":
			return <p className={aside}>{item.message}</p>;
		case "error":
			return (
				<div className={cx(rowClass, "py-2")}>
					<Problem>{item.failure.message}</Problem>
				</div>
			);
		case "notification":
			return <p className={aside}>{item.summary}</p>;
		default: {
			const label =
				item.title ||
				(item.type === "command_execution"
					? item.input
					: item.type === "file_change"
						? item.fileName
						: item.type === "approval_request" || item.type === "dynamic_tool"
							? item.toolName
							: null);
			const Icon = stepIcons[item.type] ?? Wrench;
			return (
				<details
					className={cx(rowClass, "group")}
					onToggle={(event) => setOpen(event.currentTarget.open)}
				>
					<summary
						className={cx(
							stepClass,
							"cursor-pointer list-none items-center text-muted-foreground marker:hidden",
						)}
					>
						{item.status === "running" ? (
							<LoaderCircle
								size={16}
								className="w-6 motion-safe:animate-spin"
							/>
						) : (
							<Icon
								size={16}
								className={cx("w-6", item.status === "failed" && "text-danger")}
							/>
						)}
						<span className="flex-1 truncate">{label || text.tool}</span>
						<ChevronRight size={14} className="group-open:rotate-90" />
					</summary>
					{open && <ToolOutput item={row.item} rpc={rpc} text={text} />}
				</details>
			);
		}
	}
});
