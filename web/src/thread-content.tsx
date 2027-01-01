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

export function MessageMarkdown({ text }: { text: string }) {
	return (
		<div className="markdown">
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
								src={src}
								alt={alt ?? ""}
								loading="lazy"
								referrerPolicy="no-referrer"
							/>
						) : (
							<span>{alt}</span>
						),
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
		<img className="attachment-image" src={src} alt={name} loading="lazy" />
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
		<div className="step-detail">
			{failed && <Problem>{text.outputError}</Problem>}
			{omitted && !running && !detail && !failed && rpc && (
				<p>{text.loading}</p>
			)}
			{running && stream?.truncated && <p>{text.clipped}</p>}
			{body.type === "command_execution" && <pre>{body.input}</pre>}
			{output && <pre>{output}</pre>}
		</div>
	);
}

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
					className={user ? "row user-message" : "row agent-message"}
					aria-label={user ? text.you : text.agent}
				>
					<MessageMarkdown text={item.text} />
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
				<article className="row plan">
					<div>
						<h2 className="plan-name">
							<ListChecks size={14} />
							{text.plan}
						</h2>
						<MessageMarkdown text={item.markdown} />
					</div>
				</article>
			);
		case "system_notice":
			return <p className="row aside">{item.message}</p>;
		case "error":
			return (
				<div className="row">
					<Problem>{item.failure.message}</Problem>
				</div>
			);
		case "notification":
			return <p className="row aside">{item.summary}</p>;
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
					className={`row step ${item.status === "failed" ? "failed" : ""}`}
					onToggle={(event) => setOpen(event.currentTarget.open)}
				>
					<summary className="step-line">
						{item.status === "running" ? (
							<LoaderCircle size={16} className="step-icon spin" />
						) : (
							<Icon size={16} className="step-icon" />
						)}
						<span>{label || text.tool}</span>
						<ChevronRight size={14} className="step-chevron" />
					</summary>
					{open && <ToolOutput item={row.item} rpc={rpc} text={text} />}
				</details>
			);
		}
	}
});
