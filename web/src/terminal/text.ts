/** The words of a terminal, which only the web client says. */
export const terminalText = {
	en: {
		loading: "Loading the terminal…",
		failed: "Couldn’t load the terminal. Try again, or reload this page.",
		retry: "Try again",
		muchOutput: "Too much output to read out. Move to the lines to read them.",
		/** The name of the field that takes what is typed. */
		field: (name: string) => `${name}. Shift+F6 leaves it.`,
		/** Where Shift+F6 goes, from which Tab goes on. */
		outside: (name: string) => `Left ${name}.`,
		keys: "Keys for the terminal",
		left: "Left arrow",
		down: "Down arrow",
		up: "Up arrow",
		right: "Right arrow",
	},
	ko: {
		loading: "터미널을 불러오는 중…",
		failed:
			"터미널을 불러오지 못했어요. 다시 시도하거나 페이지를 새로고침해 주세요.",
		retry: "다시 시도",
		muchOutput: "출력이 많아 다 읽지 않아요. 줄로 이동하면 읽을 수 있어요.",
		field: (name: string) => `${name}. Shift+F6을 누르면 나가요.`,
		outside: (name: string) => `${name}에서 나왔어요.`,
		keys: "터미널 키",
		left: "왼쪽 화살표",
		down: "아래쪽 화살표",
		up: "위쪽 화살표",
		right: "오른쪽 화살표",
	},
};

export type TerminalText = (typeof terminalText)["en"];
