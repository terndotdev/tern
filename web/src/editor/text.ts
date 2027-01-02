/** The words of the editor and of a diff, which only the web client says. */
export const editorText = {
	en: {
		loading: "Loading…",
		failed: "Couldn’t load this view. Try again, or reload this page.",
		retry: "Try again",
		/** The name of a file that can be edited, whose Tab indents. */
		field: (name: string) => `${name}. Press Escape, then Tab to leave.`,
		oldLine: "Old line",
		newLine: "New line",
		change: "Change",
		code: "Code",
		added: "Added",
		removed: "Removed",
	},
	ko: {
		loading: "불러오는 중…",
		failed:
			"화면을 불러오지 못했어요. 다시 시도하거나 페이지를 새로고침해 주세요.",
		retry: "다시 시도",
		field: (name: string) => `${name}. Esc를 누른 뒤 Tab을 누르면 나가요.`,
		oldLine: "이전 줄",
		newLine: "새 줄",
		change: "변경",
		code: "코드",
		added: "추가됨",
		removed: "삭제됨",
	},
};

export type EditorText = (typeof editorText)["en"];
