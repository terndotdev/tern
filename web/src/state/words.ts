import type {
	wire$Ago as Ago,
	wire$Branch as Branch,
	wire$Elapsed as Elapsed,
	wire$Status as Status,
} from "./generated";

export type Words = {
	pinned: string;
	snoozed: string;
	settled: string;
	found: string;
	pin: string;
	unpin: string;
	settle: string;
	unsettle: string;
	search: string;
	status: Record<Status, string>;
	branch: (branch: Branch) => string;
	elapsed: (elapsed: Elapsed) => string;
	ago: (ago: Ago) => string;
};

/**
 * The words of crates/sidebar-view/src/text.rs. They are written again only until that table is
 * in a crate without GPUI.
 */
export const words: Record<"en" | "ko", Words> = {
	en: {
		pinned: "Pinned",
		snoozed: "Snoozed",
		settled: "Settled",
		found: "In messages",
		pin: "Pin",
		unpin: "Unpin",
		settle: "Settle",
		unsettle: "Unsettle",
		search: "Search",
		status: {
			approval: "Approval",
			input: "Input",
			settingUp: "Setting up",
			working: "Working",
			waiting: "Waiting",
			limited: "Limited",
			failed: "Failed",
			done: "Done",
		},
		branch: (branch) => {
			if (branch === "detached") return "Detached HEAD";
			if (branch === "reading") return "Checking branch…";
			if (branch === "unavailable") return "Branch unavailable";
			if ("recorded" in branch) return `Recorded as ${branch.recorded}`;
			return branch.checkedOut;
		},
		elapsed: (elapsed) => {
			if ("seconds" in elapsed) return `${elapsed.seconds}s`;
			if ("minutes" in elapsed) return `${elapsed.minutes}m`;
			const [hours, minutes] = elapsed.hoursMinutes;
			return `${hours}h ${minutes}m`;
		},
		ago: (ago) => {
			if (ago === "now") return "now";
			if ("minutes" in ago) return `${ago.minutes}m`;
			if ("hours" in ago) return `${ago.hours}h`;
			return `${ago.days}d`;
		},
	},
	ko: {
		pinned: "고정됨",
		snoozed: "미뤄 둠",
		settled: "완료됨",
		found: "메시지에서 찾음",
		pin: "고정",
		unpin: "고정 해제",
		settle: "완료로 표시",
		unsettle: "완료 해제",
		search: "검색",
		status: {
			approval: "승인 대기",
			input: "입력 대기",
			settingUp: "준비 중",
			working: "작업 중",
			waiting: "대기 중",
			limited: "한도 도달",
			failed: "실패",
			done: "완료",
		},
		branch: (branch) => {
			if (branch === "detached") return "Detached HEAD";
			if (branch === "reading") return "브랜치 확인 중…";
			if (branch === "unavailable") return "브랜치를 확인할 수 없어요";
			if ("recorded" in branch) return `원래 브랜치 ${branch.recorded}`;
			return branch.checkedOut;
		},
		elapsed: (elapsed) => {
			if ("seconds" in elapsed) return `${elapsed.seconds}초`;
			if ("minutes" in elapsed) return `${elapsed.minutes}분`;
			const [hours, minutes] = elapsed.hoursMinutes;
			return `${hours}시간 ${minutes}분`;
		},
		ago: (ago) => {
			if (ago === "now") return "지금";
			if ("minutes" in ago) return `${ago.minutes}분`;
			if ("hours" in ago) return `${ago.hours}시간`;
			return `${ago.days}일`;
		},
	},
};
