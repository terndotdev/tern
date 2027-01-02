/** The words of a device's screen, which only the web client says. */
export const deviceText = {
	en: {
		loading: "Loading…",
		failed: "Couldn’t load this view. Try again, or reload this page.",
		retry: "Try again",
		/** The name of what takes the keys, which are the device's then. */
		screen: (name: string) => `${name}. Shift+F6 leaves it.`,
		/** Where Shift+F6 goes, from which Tab goes on. */
		outside: (name: string) => `Left ${name}.`,
		starting: "Waiting for the device’s screen…",
		waiting: "No new picture from the device. Input is paused.",
		lost: "Reconnecting to the device. Input is paused.",
		broken: "Couldn’t show the device’s screen.",
		insecure:
			"The device’s screen shows only over a secure connection. Open tern at an HTTPS address.",
		missing:
			"This browser can’t show a device’s screen. Update it, or open tern in another one.",
		unsupported:
			"This browser can’t play the device’s video. Open tern in another one.",
	},
	ko: {
		loading: "불러오는 중…",
		failed:
			"화면을 불러오지 못했어요. 다시 시도하거나 페이지를 새로고침해 주세요.",
		retry: "다시 시도",
		screen: (name: string) => `${name}. Shift+F6을 누르면 나가요.`,
		outside: (name: string) => `${name}에서 나왔어요.`,
		starting: "기기 화면을 기다리는 중…",
		waiting: "기기에서 새 화면이 오지 않아 입력을 멈췄어요.",
		lost: "기기에 다시 연결하는 동안 입력을 멈췄어요.",
		broken: "기기 화면을 표시하지 못했어요.",
		insecure:
			"기기 화면은 보안 연결에서만 볼 수 있어요. HTTPS 주소로 tern을 열어 주세요.",
		missing:
			"이 브라우저에서는 기기 화면을 볼 수 없어요. 업데이트하거나 다른 브라우저에서 tern을 열어 주세요.",
		unsupported:
			"이 브라우저는 기기 영상을 재생할 수 없어요. 다른 브라우저에서 tern을 열어 주세요.",
	},
};

export type DeviceText = (typeof deviceText)["en"];
