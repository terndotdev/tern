const pingEvery = 10000;
/** How long an open socket may say nothing before it counts as dead. */
const longestSilence = 35000;
/** The same once a probe has asked, for a person who just came back and waits. */
const probeSilence = 5000;
/** Until the first snapshot is in, a slow network holds the answer back behind it. */
const loadingSilence = 15000;
/** How late a timer may run before it means that the page was asleep. */
const lateTick = 5000;
const lateProbe = 1000;

/**
 * Pings an open socket and calls `lost` once when it stops answering. Only time the page was
 * awake counts: a frozen page runs no timers and hears nothing, whatever the socket does.
 */
export class Heartbeat {
	/** Set once the first snapshot has arrived. */
	loaded = false;
	private readonly ticks = setInterval(() => this.tick(), pingEvery);
	private tickedAt = Date.now();
	private heardAt = Date.now();
	/**
	 * Pings without a Pong yet. At zero the last ping was answered. This rests on the server
	 * sending exactly one Pong for each Ping, in order (`receive` in
	 * `crates/server/src/own/socket.rs`).
	 */
	private unanswered = 0;
	private deadline?: ReturnType<typeof setTimeout>;

	constructor(
		private readonly socket: WebSocket,
		private readonly lost: () => void,
	) {}

	/** Asks for an answer soon. A probe that is under way goes on. */
	probe() {
		if (this.deadline !== undefined) return;
		this.ping();
		this.awaitAnswer();
	}

	/** Gives up a probe, since the page may be frozen from now on. */
	sleep() {
		clearTimeout(this.deadline);
		this.deadline = undefined;
	}

	/** Takes in a frame that held `pongs` answers to a ping. */
	heard(pongs: number) {
		this.heardAt = Date.now();
		this.unanswered -= pongs;
		if (this.deadline === undefined) return;
		this.sleep();
		// Other frames may have been waiting since before the page slept, so they only win time.
		if (this.unanswered > 0) this.awaitAnswer();
	}

	stop() {
		clearInterval(this.ticks);
		this.sleep();
	}

	private tick() {
		const now = Date.now();
		const slept = now - this.tickedAt > pingEvery + lateTick;
		this.tickedAt = now;
		if (slept) this.heardAt = now;
		else if (now - this.heardAt > longestSilence) {
			this.lost();
			return;
		}
		this.ping();
		// A computer can sleep and wake without the page being told.
		if (slept) this.awaitAnswer();
	}

	private ping() {
		if (this.socket.readyState !== 1) return;
		this.socket.send('{"_tag":"Ping"}');
		this.unanswered++;
	}

	private awaitAnswer() {
		// Browsers slow a hidden page's timers. It is probed when it is visible again.
		if (this.deadline !== undefined || document.visibilityState === "hidden")
			return;
		const silence = this.loaded ? probeSilence : loadingSilence;
		const askedAt = Date.now();
		this.deadline = setTimeout(() => {
			this.deadline = undefined;
			if (Date.now() - askedAt > silence + lateProbe) this.probe();
			else this.lost();
		}, silence);
	}
}
