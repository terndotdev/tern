/** How many cells a terminal shows. */
export type Size = { cols: number; rows: number };

/** What a shell's stream does to the emulator, each call in the order of the stream. */
export type Screen = {
	/** Shows output as it comes. What a program asks in it is answered. */
	write(data: string): void;
	/**
	 * Starts over from what the shell said so far, as a snapshot has it. The programs asked
	 * their questions long ago, so they go unanswered now. `size` is that of the PTY, where the
	 * server says one.
	 */
	replay(history: string, size?: Size): void;
	/** Empties the screen and what scrolled off it. */
	clear(): void;
	/** Takes the size the PTY has, which is the least of everyone's who has it open. */
	resize(size: Size): void;
};

/** A shell on the server, as an emulator needs it. */
export type Session = {
	/**
	 * Follows the shell on `screen`, once it is known what fits. Returns how to stop. Nothing is
	 * written to `screen` after that.
	 */
	attach(screen: Screen, size: Size): () => void;
	/**
	 * What the user typed or pasted, of any length. A `reply` is the emulator's answer to a
	 * program, which the server takes from one viewer only.
	 */
	input(data: string, reply: boolean): void;
	/** The space now fits `size`. The screen takes it at once, unless the server said another. */
	fit(size: Size): void;
};
