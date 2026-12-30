"""The long conversations scripts/benchmark-desktop.py opens and scrolls
(docs/performance.md, "Desktop benchmarks"), and what tern has to show of each.

Their rows are copies of a turn upstream's server recorded, with ids, places and texts
of their own. The texts, the output of the commands, the changes and the pages are made
here, the same on every run, so what tern shows is checked against the same text it
was made from: how it ends, how tall it is at least, and the colors down a page.
"""

import base64
import collections
import datetime
import json
import os
import struct
import zlib

# The recorded turn each one here is copied from: a question, two answers, a step of
# each kind and a checkpoint.
SOURCE = "t-show"
RUN = "run:thread:t-show:ordinal:1"
LAST_RUN = RUN[:-1] + "2"

# An item of a thread: its recorded type, what its payload says in place of the recorded
# one, and what tern has to show of it.
Item = collections.namedtuple("Item", "kind payload end least page", defaults=(None, 0, None))

# How little of a line of text any system draws, in CSS pixels, to tell a row that shows
# only a part.
LEAST_LINE = 14


class Conversation:
    """A thread of the benchmark: its turns, each a list of items, and how it is scrolled.

    `trace` is the pixels and the frames of each scroll that is timed. With `reads` tern
    scrolls to the first message before, and reads the pages on the way. With `unfold`
    every turn and step is opened, which tern shows folded. `files` are the pages it
    shows, by the name the server keeps each under.
    """

    def __init__(self, name, turns, trace, reads=False, unfold=False, files=None):
        self.name, self.thread = name, f"t-{name}"
        self.turns, self.trace = turns, trace
        self.reads, self.unfold = reads, unfold
        self.files = files or {}
        # Every item in its place, by the end of the id it gets.
        self.items = {
            f"{self.thread}.{turn}.{place}": item
            for turn, items in enumerate(turns, 1)
            for place, item in enumerate(items, 1)
        }

    def counts(self):
        """What it is made of, and how many frames scroll it and how far."""
        pages = sum(item.page is not None for item in self.items.values())
        messages = sum(item.kind.endswith("_message") for item in self.items.values())
        counts = {
            "messages": messages,
            "steps": len(self.items) - messages - pages,
            "pages": pages,
            "scrolled_frames": sum(frames for _, frames in self.trace),
            "pixels": sum(abs(pixels) * frames for pixels, frames in self.trace),
        }
        return {name: count for name, count in counts.items() if count}


# --- The texts --------------------------------------------------------------


def least(text):
    """How tall a text is at least: its lines, however narrow, less what Markdown hides."""
    hidden = ("```", "| ---")
    lines = [line for line in text.splitlines() if line.strip() and not line.startswith(hidden)]
    return LEAST_LINE * len(lines)


def question(text):
    return Item("user_message", {"text": text}, text[-20:], least(text))


def answer(text, end):
    text = f"{text}\n\n{end}"
    return Item("assistant_message", {"text": text}, end, least(text))


def command(line, output):
    shown = {"input": line, "output": "\n".join(output), "title": "Ran command"}
    # The colors of a line are none of what it shows.
    return Item("command_execution", shown, output[-1], LEAST_LINE * len(output))


def edit(path, diff):
    text = "\n".join(diff)
    return Item("file_change", {"fileName": path, "diffStr": text}, diff[-1], least(text))


def read(path, text):
    output = [{"type": "content", "content": {"type": "text", "text": text}}]
    asked = {"toolName": "Read", "title": f"Read {path}", "input": {"path": path}}
    return Item("dynamic_tool", {**asked, "output": output}, text[-20:], least(text))


KINDS = (
    "It writes them in one batch now, and the readers wait for none of it.",
    "Three places wrote on their own:\n\n- `store::write` took a **lock for each row**\n"
    "- `store::flush` *waited* for the readers\n- [the notes](https://example.com/notes) said "
    "to retry\n- `store::close` did both",
    "저장소는 이제 한 번에 하나의 묶음만 씁니다. 읽는 쪽은 묶음이 끝날 때까지 기다리지 않고, "
    "마지막으로 저장된 내용을 그대로 읽습니다.\n\n다시 시도할 때도 같은 묶음을 씁니다.",
    "| Part | Rows | Median | Result |\n| --- | ---: | ---: | --- |\n"
    "| `index` | 4,120 | 1.2 ms | kept |\n| `search` | 980 | 3.4 ms | kept |\n"
    "| `import` | 12 | 0.3 ms | dropped |",
    "The first call opens the file, and every call after it reads what is left. A call that "
    "comes while another one writes gets the text as it was before, which is what the list "
    "shows anyway.\n\nNothing has to be told about it, since the next read brings the rest.",
    "1. Open the store.\n2. Read the rows it kept.\n3. Compare them with the ones asked for.\n"
    "4. Write what differs, in one batch.\n5. Tell the readers.",
    "```rust\nfn part(store: &Store, turn: u32) -> Result<Row, Error> {\n"
    "    let row = store.read(turn)?; // the newest\n    row.check()?;\n    Ok(row)\n}\n```",
    "> A reader never sees half of a change.\n\nThat holds for *every* reader, also one that "
    "**started before** the batch and ends after it.",
    "### What changed\n\nThe import is a batch of its own:\n\n- it reads first\n"
    "  - from the file\n  - then from the store\n- it writes last",
)

# tern parses a text of more than 4 kB beside the window, after its row is there.
LONG = 25


def messages():
    """1,000 messages of text and Markdown, of which every 25th answer is a long one."""
    turns = []
    for turn in range(1, 501):
        asked = question(f"What does part {turn} do when it is read while another one writes?")
        text = KINDS[turn % len(KINDS)]
        if turn % LONG == 0:
            text = "\n\n".join(
                f"#### Part {turn}.{part}\n\n{KINDS[(turn + part) % len(KINDS)]}"
                for part in range(1, 30)
            )
        turns.append([asked, answer(text, f"End of answer {turn}.")])
    # Down half of it and back, once all of it is loaded.
    return Conversation("messages", turns, [(120, 500), (-120, 500)], reads=True)


def log(turn, step):
    """The output of a build with its colors, 60 lines."""
    lines = [
        f"\x1b[1m\x1b[32m   Compiling\x1b[0m part_{turn}_{line} v0.{step}.{line} "
        f"(/W/main/crates/part_{line})"
        if line % 3
        else f"\x1b[33mwarning\x1b[0m: unused variable: `row_{line}` in \x1b[36m{line}.rs\x1b[0m"
        for line in range(1, 60)
    ]
    return [*lines, f"done {turn}.{step}"]


def diff(turn, step):
    """A change of 40 lines, half of them replaced."""
    path = f"/W/main/src/part_{step}.rs"
    lines = [f"--- {path}", f"+++ {path}", "@@ -1,24 +1,24 @@"]
    for line in range(1, 13):
        lines += [
            f" fn part_{line}(store: &Store) -> Result<Row, Error> {{",
            f"-    store.read({line * turn}).map_err(Error::from)",
            f"+    store.batch(|batch| batch.read({line * turn}))",
        ]
    return [*lines, f"+// edit {turn}.{step}"]


def code(turn):
    """Three blocks of code in three languages."""
    rust = "\n".join(
        f"    let part_{line} = store.read(turn, {line})?; // {line * 128} rows"
        for line in range(1, 31)
    )
    script = "\n".join(
        f"  const row{line} = await store.read({line}, {{ turn: {turn} }});"
        for line in range(1, 21)
    )
    return (
        f"The store reads in batches now:\n\n```rust\nfn turn_{turn}(store: &Store) -> Rows {{\n"
        f"{rust}\n    Rows::of(turn)\n}}\n```\n\nThe web client does the same:\n\n"
        f"```ts\nexport async function turn{turn}(store: Store) {{\n{script}\n}}\n```\n\n"
        f"To see it:\n\n```sh\ncargo test -p store --locked\nnpm test -- turn{turn}\n```"
    )


def work():
    """Ten turns of commands with their output, changed files, and answers of code."""
    turns = []
    for turn in range(1, 11):
        items = [question(f"Read part {turn} in one batch, and show me that it still works.")]
        for round_ in range(3):
            step = round_ * 5
            items += [
                answer(f"I look at `part_{step}` first.", f"Next is step {turn}.{step}."),
                read(f"/W/main/src/part_{step}.rs", "\n".join(diff(turn, step)[3:])),
                edit(f"/W/main/src/part_{step}.rs", diff(turn, step)),
                command("cargo build --locked", log(turn, step)),
                command(f"cargo test -p part_{step}", log(turn, step + 1)),
            ]
        items.append(answer(code(turn), f"End of answer {turn}."))
        turns.append(items)
    # From its end up, and back.
    return Conversation("work", turns, [(-120, 500), (120, 500)], unfold=True)


# --- The pages --------------------------------------------------------------

# Down the middle of each picture runs a stripe of these, so what a page shows at any
# height is known.
STRIPE = (
    *((200, 60, 60), (60, 160, 70), (60, 90, 200), (220, 190, 60)),
    *((170, 70, 180), (60, 180, 190), (40, 44, 52), (235, 235, 235)),
)
# In CSS pixels: the page's own padding (`BASE_CSS` in crates/preview/src/page.rs), its
# heading, and each row of two pictures with the gap over it.
PADDING, HEADING, GAP, PICTURE, BAND = 8, 56, 8, 600, 100
ROWS = 4
PAGE_HEIGHT = 2 * PADDING + HEADING + ROWS * (GAP + PICTURE)
# A screenshot of a display with two pixels to a point, half as wide as a page.
WIDTH = 740
# An agent says at most this, and the page is measured as it is drawn.
SAID_HEIGHT = 2_000


def color(page, row, side, band):
    return STRIPE[(page * 3 + row * 2 + side + band) % len(STRIPE)]


def picture(page, row, side):
    """A PNG as tall as two pixels a point: the stripe, and lines like text beside it."""
    seed = page * 97 + row * 31 + side + 1
    lines = bytearray()
    for y in range(PICTURE * 2):
        if y % 12 == 0:
            text = bytearray()
            while len(text) < WIDTH * 3:
                seed = (seed * 1_103_515_245 + 12_345) % 2**31
                ink = 250 if y % 24 else 90 + seed % 120
                text += bytes([ink]) * (3 * (4 + seed // 7 % 24))
            stripe = bytes(color(page, row, side, y // (BAND * 2))) * (WIDTH // 5)
            start = WIDTH * 2 // 5 * 3
            text[start : start + len(stripe)] = stripe
            # Each line starts with how it is packed, here not at all.
            line = b"\0" + bytes(text[: WIDTH * 3])
        lines += line

    def chunk(kind, data):
        checked = kind + data
        return struct.pack(">I", len(data)) + checked + struct.pack(">I", zlib.crc32(checked))

    header = struct.pack(">IIBBBBB", WIDTH, PICTURE * 2, 8, 2, 0, 0, 0)
    parts = ((b"IHDR", header), (b"IDAT", zlib.compress(bytes(lines))), (b"IEND", b""))
    png = b"\x89PNG\r\n\x1a\n" + b"".join(chunk(kind, data) for kind, data in parts)
    return base64.b64encode(png).decode()


def page_html(page):
    rows = "".join(
        '<div class="row">'
        + "".join(
            f'<img alt="" src="data:image/png;base64,{picture(page, row, side)}">'
            for side in range(2)
        )
        + "</div>"
        for row in range(ROWS)
    )
    style = (
        f"header{{height:{HEADING}px;font-size:18px}}"
        f".row{{display:flex;gap:{GAP}px;margin-top:{GAP}px}}"
        f"img{{flex:1;width:0;min-width:0;height:{PICTURE}px;display:block}}"
    )
    return (
        f"<!doctype html><title>Screens {page}</title><style>{style}</style>"
        f"<header>Screens {page}, before and after</header>{rows}"
    )


def page_colors(page, side, every):
    """The color `every` so many CSS pixels down the page, from the middle of the first on,
    in the picture on this side. None where it is another part of the page, or the edge of
    two colors."""
    found = []
    for at in range(int(PAGE_HEIGHT / every)):
        y = (at + 0.5) * every - PADDING - HEADING
        row, down = divmod(y, GAP + PICTURE)
        band, into = divmod(down - GAP, BAND)
        inside = 0 <= row < ROWS and down >= GAP and 5 < into < BAND - 5
        found.append(color(page, int(row), side, int(band)) if inside else None)
    return found


def shown_page(name, number, content):
    """The step that shows page `number` of the conversation, and its file by the name the
    server keeps it under."""
    attachment = f"t-{name}-00000000-0000-4000-8000-{number:012d}-html"
    facts = {"attachmentId": attachment, "title": f"Screens {number}", "height": SAID_HEIGHT}
    payload = {
        "toolName": "mcp__tern__html_render",
        "title": None,
        "input": {"title": facts["title"], "height": SAID_HEIGHT},
        "output": {"htmlRender": facts, "message": "Shown to the reader above your reply."},
    }
    item = Item("dynamic_tool", payload, None, PAGE_HEIGHT, content)
    return item, {f"{attachment}.html": page_html(content)}


def pages():
    """Two tall pages of screenshots in one turn, as in #1088 and #1136, after three turns
    of text."""
    turns = [
        [
            question(f"Take the screens of part {turn}."),
            answer(KINDS[turn], f"End of answer {turn}."),
        ]
        for turn in range(1, 4)
    ]
    shown, files = [], {}
    for page in range(2):
        item, file = shown_page("pages", page, page)
        shown.append(item)
        files.update(file)
    turns.append(
        [question("Show me both screens."), *shown, answer("Both are above.", "End of answer 4.")]
    )
    # Up to the top of the first page and back, 13 times.
    return Conversation("pages", turns, [(-120, 40), (120, 40)] * 13, files=files)


def gallery():
    """Twelve tall pages, two in a turn: more than tern keeps ready for the GPU once they are
    out of view (`UNSEEN` in crates/ui/src/textures.rs)."""
    turns, files = [], {}
    for turn in range(1, 7):
        shown = []
        for page in (turn * 2 - 2, turn * 2 - 1):
            # They need not differ, and the check of what a page shows is not theirs.
            item, file = shown_page("gallery", page, 0)
            shown.append(item)
            files.update(file)
        asked = question(f"Show me both screens of part {turn}.")
        turns.append([asked, *shown, answer("Both are above.", f"End of answer {turn}.")])
    # Up a page at a time to the first one, and back at once. The wheel turns further than
    # there is to go, so the same rows are in view at the end however tall tern took a page
    # to be before it measured it.
    return Conversation("gallery", turns, [(-120, 21)] * 13 + [(120, 300)], files=files)


CONVERSATIONS = (messages, work, pages)


# --- The rows ---------------------------------------------------------------


def add(insert, recorded, conversations, project, folder):
    """Hands `insert` each row of the conversations as its table and columns, in `project`."""
    source = {
        table: [row for row in rows if row.get("thread_id") == SOURCE]
        for table, rows in recorded.items()
    }
    for conversation in conversations:
        for table, row in Copies(source, conversation, project, folder).rows():
            insert(table, row)


class Copies:
    """The rows of one conversation, copied from the recorded thread's."""

    THREAD_TABLES = (
        "orchestration_v2_projection_threads",
        "orchestration_v2_projection_provider_threads",
        "orchestration_v2_projection_provider_sessions",
        "orchestration_v2_projection_provider_session_bindings",
        "orchestration_v2_projection_checkpoint_scopes",
    )
    TURN_TABLES = (
        "orchestration_v2_projection_runs",
        "orchestration_v2_projection_run_attempts",
        "orchestration_v2_projection_provider_turns",
        "orchestration_v2_projection_nodes",
        "orchestration_v2_projection_checkpoints",
    )
    ITEMS = "orchestration_v2_projection_turn_items"
    MESSAGES = "orchestration_v2_projection_messages"
    NODES = "orchestration_v2_projection_nodes"
    POSITIONS = "orchestration_v2_turn_item_positions"

    def __init__(self, source, conversation, project, folder):
        self.source, self.conversation = source, conversation
        self.folder = folder
        self.last = len(conversation.turns)
        ids = {
            row[column]
            for table in self.THREAD_TABLES
            for row in source[table]
            for column in ("provider_thread_id", "provider_session_id", "scope_id")
            if row.get(column)
        }
        self.shared = {old: f"{old}~{conversation.thread}" for old in ids}
        self.shared.update({SOURCE: conversation.thread, "p-main": project})

        # What the recorded turn is made of: the ids every item of it shares, and a row
        # of each type of item.
        attempt = self.one("orchestration_v2_projection_run_attempts", run_id=RUN)
        turn = self.one(
            "orchestration_v2_projection_provider_turns", run_attempt_id=attempt["attempt_id"]
        )
        checkpoint = self.one("orchestration_v2_projection_checkpoints", run_id=RUN)
        self.root = attempt["root_node_id"]
        self.turn_ids = [
            *(RUN, attempt["attempt_id"], turn["provider_turn_id"], self.root),
            checkpoint["checkpoint_id"],
        ]
        items = [row for row in source[self.ITEMS] if row["run_id"] == RUN]
        self.kinds = {row["type"]: row for row in reversed(items)}

    def one(self, table, **where):
        return next(
            row
            for row in self.source[table]
            if all(row[column] == value for column, value in where.items())
        )

    def rows(self):
        last = self.named(self.last)
        # The recorded thread's own rows name the second of its two turns, its latest.
        latest = self.one("orchestration_v2_projection_run_attempts", run_id=LAST_RUN)
        last.update({LAST_RUN: last[RUN], latest["root_node_id"]: last[self.root]})
        ends = {"last_run_ordinal": self.last, "lastRunOrdinal": self.last}
        for table in self.THREAD_TABLES:
            for row in self.source[table]:
                title = {"title": f"Long {self.conversation.name}"} if "title" in row else {}
                yield table, self.copy(row, last, self.last, {**ends, **title})
        for turn, items in enumerate(self.conversation.turns, 1):
            yield from self.turn(turn, items)

    def named(self, turn):
        """The new name of each id a turn has."""
        mark = f"{self.conversation.thread}.{turn}"
        return {**self.shared, **{old: f"{old}~{mark}" for old in self.turn_ids}}

    def turn(self, turn, items):
        ids = self.named(turn)
        edits = [item for item in items if item.kind == "file_change"]
        files = [
            {"path": item.payload["fileName"], "kind": "modified", "additions": 13, "deletions": 12}
            for item in edits
        ]
        places = {
            "ordinal": turn,
            "ordinal_within_scope": turn,
            "ordinalWithinScope": turn,
            "app_run_ordinal": turn,
            "appRunOrdinal": turn,
            "files": files,
        }
        for table in self.TURN_TABLES:
            for row in self.source[table]:
                known = [row.get(column) for column in ("run_id", "provider_turn_id", "node_id")]
                own = known[0] == RUN or known[1] in self.turn_ids
                if own and (table != self.NODES or known[2] == self.root):
                    # The checkpoint before it is the one of the turn before, or none.
                    parent = {"parent_checkpoint_id": None, "parentCheckpointId": None}
                    yield table, self.copy(row, ids, turn, {**places, **parent})
        for place, item in enumerate(items, 1):
            yield from self.item(turn, place, item, ids)

    def item(self, turn, place, item, ids):
        row = self.kinds[item.kind]
        payload = json.loads(row["payload_json"])
        own = [row["turn_item_id"], payload.get("messageId")]
        if row["node_id"] != self.root:
            own.append(row["node_id"])
        mark = f"{self.conversation.thread}.{turn}.{place}"
        ids = {**ids, **{old: f"{old}~{mark}" for old in own if old}}
        values = {**item.payload, "ordinal": turn * 1_000_000 + place}
        yield self.ITEMS, self.copy(row, ids, turn, values)
        position = self.one(self.POSITIONS, turn_item_id=row["turn_item_id"])
        yield self.POSITIONS, self.copy(position, ids, turn, values)
        if row["node_id"] != self.root:
            node = self.one(self.NODES, node_id=row["node_id"])
            yield self.NODES, self.copy(node, ids, turn, {})
        if payload.get("messageId"):
            message = self.one(self.MESSAGES, message_id=payload["messageId"])
            yield self.MESSAGES, self.copy(message, ids, turn, item.payload)

    def copy(self, row, ids, turn, values):
        """The row with the ids renamed, `turn` minutes later, and `values` in place of the
        columns and the fields of its payload they name."""

        def renamed(value):
            if isinstance(value, dict):
                return {key: renamed(inner) for key, inner in value.items()}
            if isinstance(value, list):
                return [renamed(inner) for inner in value]
            if not isinstance(value, str):
                return value
            return ids.get(value) or later(value, turn).replace("/W/main", self.folder)

        copied = {}
        for column, value in row.items():
            if column == "payload_json":
                payload = renamed(json.loads(value))
                # A step names its own title, which a page has none of.
                payload.update(
                    {name: renamed(new) for name, new in values.items() if name in payload}
                )
                # As the server writes it: it reads no thread it would not write back alike.
                copied[column] = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
            else:
                copied[column] = renamed(values.get(column, value))
        return copied


def later(text, minutes):
    """The time `text` is, so many minutes later, or `text` when it is none."""
    if len(text) != 24 or text[-1] != "Z":
        return text
    try:
        time = datetime.datetime.strptime(text, "%Y-%m-%dT%H:%M:%S.%fZ")
    except ValueError:
        return text
    time += datetime.timedelta(minutes=minutes)
    return f"{time.isoformat(timespec='milliseconds')}Z"


def write_files(conversations, folder):
    """Puts the pages where the server keeps what a thread's messages carry."""
    os.makedirs(folder, exist_ok=True)
    for conversation in conversations:
        for name, text in conversation.files.items():
            with open(os.path.join(folder, name), "w", encoding="utf-8", newline="") as file:
                file.write(text)
