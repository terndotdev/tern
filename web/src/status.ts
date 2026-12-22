import type { server$EnvironmentDescriptor } from "./protocol/generated";

export const messages = {
	en: {
		checking: "Looking for a tern server…",
		available: "Server available",
		unavailable: "Couldn’t reach the server.",
		retry: "Try again",
	},
	ko: {
		checking: "tern 서버를 찾고 있어요…",
		available: "서버를 찾았어요",
		unavailable: "서버에 연결할 수 없어요.",
		retry: "다시 시도",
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
