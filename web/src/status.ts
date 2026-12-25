import type { server$EnvironmentDescriptor } from "./protocol/generated";

export const messages = {
	en: {
		connectTitle: "Connect to tern",
		connectHint: "Enter the pairing code from your tern server.",
		code: "Pairing code",
		installHttps:
			"To install tern, open the server over HTTPS using remote access.",
		connect: "Connect",
		pairing: "Pairing…",
		threads: "Threads",
		signOut: "Sign out",
		connecting: "Connecting to the server…",
		offline: "Server unreachable. Reconnecting…",
		unavailable:
			"Couldn’t reach the server. Check that it’s running and try again.",
		refused: "The server refused pairing. Check the code or ask for a new one.",
		expiredCode:
			"This pairing code is invalid, expired, or already used. Try a new code.",
		limited: "Too many attempts to connect. Wait a few minutes and try again.",
		expiredSession:
			"Your session ended. Enter a new pairing code to reconnect.",
		versionMismatch:
			"This client and server use different protocol versions. Update the server or reload this page.",
		storageUnavailable:
			"Browser storage is unavailable. Allow site storage and reload this page.",
		shellUnavailable: "Couldn’t load the thread list.",
		retry: "Try again",
		noProjects: "No projects yet.",
		noThreads: "No threads yet.",
		pinned: "Pinned",
		snoozed: "Snoozed",
		settled: "Settled",
		running: "Running",
		waiting: "Waiting",
		approval: "Waiting for approval",
		needsInput: "Waiting for an answer",
		done: "Done",
		idle: "Idle",
		failed: "Failed",
		unread: "Unread",
	},
	ko: {
		connectTitle: "tern에 연결",
		connectHint: "tern 서버에서 발급한 연결 코드를 입력하세요.",
		code: "연결 코드",
		installHttps: "앱을 설치하려면 원격 접속의 HTTPS 주소를 여세요.",
		connect: "연결",
		pairing: "연결하는 중…",
		threads: "스레드",
		signOut: "로그아웃",
		connecting: "서버에 연결하는 중…",
		offline: "서버에 연결할 수 없어요. 다시 연결하는 중이에요…",
		unavailable:
			"서버에 연결할 수 없어요. 서버가 실행 중인지 확인하고 다시 시도하세요.",
		refused: "서버에서 연결을 거절했어요. 코드를 확인하거나 새로 발급받으세요.",
		expiredCode:
			"유효하지 않거나 만료된 코드예요. 이미 사용한 코드일 수도 있어요. 새 코드로 연결하세요.",
		limited: "연결을 너무 많이 시도했어요. 몇 분 뒤에 다시 시도하세요.",
		expiredSession: "세션이 끝났어요. 새 연결 코드를 입력하세요.",
		versionMismatch:
			"클라이언트와 서버의 프로토콜 버전이 달라요. 서버를 업데이트하거나 페이지를 새로고침하세요.",
		storageUnavailable:
			"브라우저 저장소를 사용할 수 없어요. 이 사이트의 저장소 사용을 허용하고 새로고침하세요.",
		shellUnavailable: "스레드 목록을 불러오지 못했어요.",
		retry: "다시 시도",
		noProjects: "아직 프로젝트가 없어요.",
		noThreads: "아직 스레드가 없어요.",
		pinned: "고정됨",
		snoozed: "미뤄둠",
		settled: "완료됨",
		running: "실행 중",
		waiting: "대기 중",
		approval: "승인 대기 중",
		needsInput: "응답 대기 중",
		done: "완료",
		idle: "대기",
		failed: "실패",
		unread: "읽지 않음",
	},
};

export function locale(language: string) {
	return /^ko(-|$)/i.test(language) ? "ko" : "en";
}

export function isServer(
	value: unknown,
): value is Pick<server$EnvironmentDescriptor, "environmentId"> {
	return (
		typeof value === "object" &&
		value !== null &&
		"environmentId" in value &&
		typeof value.environmentId === "string" &&
		value.environmentId.length > 0
	);
}
