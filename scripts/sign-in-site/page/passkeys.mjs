// Measure the web view's answers. Only the id needed for the next press lives on in this page.
// Neither credential nor an engine error (which can quote the request) goes to /record.
const bytes = (length) => crypto.getRandomValues(new Uint8Array(length));
const missing = { ok: false, said: "not there" };
const unknown = (said) => ({ ok: null, said });

function refused(error) {
  switch (error?.name) {
    case "NotAllowedError": return { ok: false, said: "refused or cancelled (NotAllowedError)" };
    case "AbortError": return unknown("cancelled (AbortError)");
    case "NotSupportedError": return { ok: false, said: "not supported (NotSupportedError)" };
    default: return unknown("passkey request failed");
  }
}

// A browser may ignore its timeout hint. End the measurement even if aborting gets no answer.
async function within(limit, ask, controller = new AbortController()) {
  let timer;
  const end = new Promise((_, reject) => {
    timer = setTimeout(() => {
      reject(new DOMException("", "TimeoutError"));
      controller.abort();
    }, limit);
  });
  try {
    return await Promise.race([ask(controller.signal), end]);
  } finally {
    clearTimeout(timer);
  }
}

export function passkeys(limit, browser = globalThis) {
  let made;
  let pending;
  function forget() {
    made = undefined;
    pending?.abort();
    pending = undefined;
  }
  const available = () => browser.PublicKeyCredential && typeof browser.navigator.credentials?.create === "function"
    && typeof browser.navigator.credentials.get === "function";

  async function support() {
    if (!available()) return missing;
    const api = browser.PublicKeyCredential;
    try {
      if (api.isUserVerifyingPlatformAuthenticatorAvailable) {
        const has = await within(limit, () => api.isUserVerifyingPlatformAuthenticatorAvailable());
        return has ? { ok: true, said: "there, with a platform authenticator" }
          : unknown("there, no user-verifying platform authenticator reported");
      }
    } catch {
      // Even a negative answer says nothing about a security key or a phone.
    }
    return unknown("there, platform authenticator unknown");
  }

  async function request(create) {
    if (create) forget();
    if (!available()) return missing;
    if (!create && !made) return unknown("make a passkey on this page first");
    const challenge = bytes(32);
    const publicKey = create ? {
      challenge,
      rp: { name: "Sign-in test site" },
      user: { id: bytes(16), name: "ada", displayName: "Ada, who is made up" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }, { type: "public-key", alg: -257 }],
      authenticatorSelection: { residentKey: "required", requireResidentKey: true, userVerification: "required" },
    } : {
      challenge,
      allowCredentials: [{ type: "public-key", id: made }],
      userVerification: "required",
    };
    const current = new AbortController();
    pending = current;
    try {
      const method = create ? "create" : "get";
      const credential = await within(limit, (signal) =>
        browser.navigator.credentials[method]({ publicKey: { ...publicKey, timeout: limit * 2 }, signal }), current);
      if (pending !== current) return unknown("cancelled");
      const response = credential?.response;
      if (credential?.type !== "public-key" || !credential.rawId?.byteLength || !response?.clientDataJSON?.byteLength) {
        return unknown("no public key credential returned");
      }
      const id = new Uint8Array(credential.rawId);
      if (create) {
        if (!response.attestationObject?.byteLength) return unknown("no registration returned");
        made = id;
        return { ok: true, said: "made" };
      }
      if (!response.signature?.byteLength || !response.authenticatorData?.byteLength) return unknown("no assertion returned");
      if (id.length !== made.length || !id.every((byte, index) => byte === made[index])) {
        return { ok: false, said: "answered with a different credential" };
      }
      return { ok: true, said: "assertion returned for the passkey just made" };
    } catch (error) {
      return error?.name === "TimeoutError" ? unknown(`no answer in ${limit / 1000} s`) : refused(error);
    } finally {
      if (pending === current) pending = undefined;
    }
  }

  return { support, make: () => request(true), use: () => request(false), forget };
}
