/** The text of a file that the editor shows, which the page keeps while it is open. */
export type FileText = {
	/** The whole text as it is when the editor opens, with the file's own line breaks. */
	text(): string;
	/**
	 * Has `show` called with the whole text each time another than this editor changed it, such as
	 * an agent. It takes the place of what shows, so call it only once no edit is to be kept.
	 * Returns how to stop.
	 */
	follow(show: (text: string) => void): () => void;
	/**
	 * The user changed the text. `read` gives the whole of it as it is when called, also once the
	 * editor closed, so a long file need not be read for each key.
	 */
	edited(read: () => string): void;
};
