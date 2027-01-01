import type { server$EnvironmentDescriptor } from "./protocol/generated";

export const messages = {
	en: {
		connectTitle: "Connect to a server",
		connectHint: "Enter the pairing code from your tern server.",
		connected: "Connected",
		selectThread: "Select a thread.",
		appMenu: "Application menu",
		toggleSidebar: "Toggle Sidebar",
		resizeSidebar: "Sidebar width",
		signOutTitle: "Sign out?",
		signOutBody: "Connecting again takes a new pairing code.",
		cancel: "Cancel",
		close: "Close",
		slowHttp:
			"Safari runs tern slowly at an HTTP address. Open it at an HTTPS address.",
		httpNotice: "HTTP address",
		loading: "Loading…",
		notFound: "Couldn’t open this thread. It may be archived or deleted.",
		code: "Pairing code",
		installHttps:
			"To install tern, open the server over HTTPS using remote access.",
		connect: "Connect",
		pairing: "Pairing…",
		threads: "Threads",
		signOut: "Sign Out",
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
		connectTitle: "서버에 연결",
		connectHint: "tern 서버에서 받은 페어링 코드를 입력해 주세요.",
		code: "페어링 코드",
		connected: "연결됨",
		selectThread: "스레드를 선택하세요.",
		appMenu: "앱 메뉴",
		toggleSidebar: "사이드바 보기/숨기기",
		resizeSidebar: "사이드바 너비",
		signOutTitle: "로그아웃할까요?",
		signOutBody: "다시 연결하려면 새 페어링 코드가 필요해요.",
		cancel: "취소",
		close: "닫기",
		slowHttp:
			"HTTP 주소로 열면 Safari에서 느리게 동작해요. HTTPS 주소로 열어 주세요.",
		httpNotice: "HTTP 주소",
		loading: "불러오는 중…",
		notFound: "스레드를 열 수 없어요. 보관했거나 삭제한 스레드일 수 있어요.",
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
		snoozed: "미뤄 둠",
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
