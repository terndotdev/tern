/*
 * Writes H.264 for the made-up device (`device.tsx`), so that the tests need no recording and no
 * encoder of the browser's. It is the least of the standard that shows any picture: each block of
 * 16 by 16 pixels is there as its colors (`I_PCM`), or not at all where it is as in the frame
 * before. That takes many bytes and no time. The numbers in brackets are those of the clauses in
 * ITU-T H.264.
 */

/** A row of bits, with the codes that H.264 writes its numbers in. */
class Bits {
	private readonly bytes: number[] = [];
	private free = 0;

	bit(value: number) {
		if (!this.free) {
			this.bytes.push(0);
			this.free = 8;
		}
		this.free--;
		this.bytes[this.bytes.length - 1] |= value << this.free;
		return this;
	}
	/** `value` in `length` bits. */
	number(length: number, value: number) {
		for (let at = length - 1; at >= 0; at--) this.bit((value >> at) & 1);
		return this;
	}
	/** Numbers as short as they are small (9.1). */
	small(...values: number[]) {
		for (const value of values) {
			const length = 32 - Math.clz32(value + 1);
			this.number(length - 1, 0).number(length, value + 1);
		}
		return this;
	}
	/** Whole bytes, from the next one on. */
	raw(values: Iterable<number>) {
		this.free = 0;
		for (const value of values) this.bytes.push(value);
		return this;
	}
	/** A unit of the stream (7.3.1), in which nothing looks like the start of another. */
	unit(header: number) {
		this.bit(1);
		const unit = [header];
		let zeros = 0;
		for (const byte of this.bytes) {
			if (zeros === 2 && byte <= 3) {
				unit.push(3);
				zeros = 0;
			}
			unit.push(byte);
			zeros = byte ? 0 : zeros + 1;
		}
		return unit;
	}
}

const high = (value: number) => (value >> 8) & 0xff;

/** Pixels as a canvas gives them. */
type Picture = { width: number; height: number; data: Uint8ClampedArray };

export class Encoder {
	/** The `AVCDecoderConfigurationRecord` of the stream. */
	readonly description: Uint8Array<ArrayBuffer>;
	private readonly across: number;
	private readonly down: number;
	private before: number[][] = [];
	private count = 0;
	private keyframes = 0;

	/** For pictures of `width` by `height`, both even. */
	constructor(
		private readonly width: number,
		private readonly height: number,
	) {
		this.across = Math.ceil(width / 16);
		this.down = Math.ceil(height / 16);
		const beyond = [this.across * 16 - width, this.down * 16 - height];
		// The sequence (7.3.2.1.1): the constrained baseline profile at level 5.1.
		const sequence = new Bits()
			.number(24, 0x42c033)
			// Frames count to 16 and show in the order they come, each from the one before it.
			.small(0, 0, 2, 1)
			.bit(0)
			.small(this.across - 1, this.down - 1)
			.number(2, 3)
			.bit(1)
			.small(0, beyond[0] / 2, 0, beyond[1] / 2)
			// What the colors mean (E.1.1): BT.709, darker and lighter than which there is room.
			.number(3, 0b100)
			.number(6, 0b110101)
			.number(24, 0x010101)
			.number(5, 0)
			// No frame has to wait for another.
			.number(2, 0b11)
			.small(0, 0, 16, 16, 0, 1)
			.unit(0x67);
		// The picture (7.3.2.2), whose slices can turn the smoothing of edges off.
		const picture = new Bits()
			.small(0, 0)
			.number(2, 0)
			.small(0, 0, 0)
			.number(3, 0)
			.small(0, 0, 0)
			.number(3, 0b100)
			.unit(0x68);
		const sized = (unit: number[]) => [high(unit.length), unit.length, ...unit];
		this.description = Uint8Array.from([
			...[1, ...sequence.slice(1, 4), 0xff, 0xe1],
			...sized(sequence),
			...[1, ...sized(picture)],
		]);
	}

	/** The next frame. A `keyframe` stands by itself, and the first one has to. */
	frame(picture: Picture, keyframe: boolean): Uint8Array<ArrayBuffer> {
		if (keyframe) this.count = 0;
		// The slice (7.3.3), which is the whole picture.
		const slice = new Bits()
			.small(0, keyframe ? 7 : 5, 0)
			.number(4, this.count % 16);
		// Two keyframes beside each other have to differ in this.
		if (keyframe) slice.small(this.keyframes++ % 2).number(2, 0);
		else slice.number(3, 0);
		slice.small(0, 1);
		this.count++;
		let same = 0;
		for (let at = 0; at < this.across * this.down; at++) {
			const block = this.block(picture, at);
			if (
				!keyframe &&
				block.every((color, n) => color === this.before[at][n])
			) {
				same++;
				continue;
			}
			this.before[at] = block;
			if (keyframe) slice.small(25);
			else slice.small(same, 30);
			same = 0;
			slice.raw(block);
		}
		if (same) slice.small(same);
		const unit = slice.unit(keyframe ? 0x65 : 0x41);
		const { length } = unit;
		return Uint8Array.from([
			length >> 24,
			length >> 16,
			high(length),
			length,
			...unit,
		]);
	}

	/** The colors of a block: how bright each pixel is, and then blue and red for each four. */
	private block({ data }: Picture, at: number) {
		const left = (at % this.across) * 16;
		const top = Math.floor(at / this.across) * 16;
		const pixel = (x: number, y: number) => {
			const column = Math.min(left + x, this.width - 1);
			const row = Math.min(top + y, this.height - 1);
			const from = 4 * (row * this.width + column);
			return [data[from], data[from + 1], data[from + 2]] as const;
		};
		const bright = ([red, green, blue]: readonly [number, number, number]) =>
			0.2126 * red + 0.7152 * green + 0.0722 * blue;
		const block: number[] = [];
		for (let y = 0; y < 16; y++)
			for (let x = 0; x < 16; x++)
				block.push(Math.round(16 + (219 / 255) * bright(pixel(x, y))));
		for (const [color, most] of [
			[2, 1.8556],
			[0, 1.5748],
		])
			for (let y = 0; y < 16; y += 2)
				for (let x = 0; x < 16; x += 2) {
					const colors = pixel(x, y);
					const apart = (colors[color] - bright(colors)) / most;
					block.push(Math.round(128 + (224 / 255) * apart));
				}
		return block;
	}
}
