"""Opens a long conversation in tern, scrolls it and times its frames, for
scripts/benchmark-desktop.py (docs/performance.md, "Desktop benchmarks").

tern says what it shows, and that is held against what the conversation is made of
(scripts/desktop_threads.py): every message, step and page in its place, whole and as
tall as it has to be, and every frame as far on as the wheel turned. So a frame that
was fast because it left something out makes the conversation's numbers invalid.
"""

import itertools
import statistics

import desktop_threads
from benchmark import Invalid

# What a frame has where the display does not say how long it shows one, as a virtual one.
ASSUMED_REFRESH = 1000 / 60

# How far off a place may be, in CSS pixels: rows end on whole pixels of the display.
NEAR = 1.5
# How far off each of red, green and blue may be, which a web view turns into its own.
NEAR_COLOR = 40

# How far a frame goes on the way up to the first message, which times only the pages read.
READING = -360

# A frame this many refreshes after the one before is late: the display showed that one twice.
# At exactly one, half of them would be, as no frame comes on the dot.
LATE = 1.5


class Pass:
    """What one launch of tern gave for a conversation."""

    def __init__(self, app, conversation):
        self.first_view = app.open_filled(conversation.thread)
        self.folded = conversation.unfold
        self.check(app, conversation, "opened")
        if self.folded:
            app.unfold()
            self.folded = False
            self.check(app, conversation, "unfolded")
        self.older_pages = []
        if conversation.reads:
            self.older_pages, steps = app.scroll_to_top(READING)
            # A long answer can still be on its way to being parsed there, so not every row
            # has to be whole.
            for number, (step, at_first_row) in enumerate(steps or [], 1):
                # There it goes only as far as there are rows.
                if not (at_first_row and READING < step.moved <= 0):
                    check_distance(step, READING, f"{number} on the way to the first message")
            self.check(app, conversation, "read to its first message")
        # How long each frame took, and how long after the one before it was done.
        self.frames, self.gaps = [], []
        before = app.shown()
        for pixels, frames in conversation.trace:
            steps = app.scroll(pixels, frames)
            check_steps(steps, pixels, frames)
            self.frames += [step.work for step in steps]
            self.gaps += [step.at - last.at for last, step in zip(steps, steps[1:])]
            self.check(app, conversation, f"scrolled by {frames} times {pixels} pixels")
        after = app.shown()
        check_back(before, after)
        # What has to be the same each time: the window, and how much it loaded in what steps.
        self.rows = after["count"]
        self.same = (self.view, self.rows, len(self.older_pages))

    def check(self, app, conversation, when):
        shown = app.shown()
        view = {name: shown[name] for name in ("width", "height", "scale")}
        view["refresh"] = shown["refresh"] or ASSUMED_REFRESH
        view["refresh_assumed"] = not shown["refresh"]
        # Something else in the window, such as a notice above the composer, can take the room.
        changed = [
            f"{name} from {before} to {view[name]}"
            for name, before in getattr(self, "view", view).items()
            if view[name] != before
        ]
        if changed:
            raise Invalid(
                "the part of the window the conversation shows in changed by the time it was "
                f"{when}: {', '.join(changed)}"
            )
        self.view = view
        try:
            ends = check_items(shown, conversation, self.folded)
            check_view(shown, conversation, ends)
        except Invalid as problem:
            raise Invalid(f"{problem}, once the conversation was {when}") from None


# --- What it shows ----------------------------------------------------------


def check_items(shown, conversation, folded):
    """Holds everything tern loaded against the conversation, in view or not: every item in
    its place, and the end of its text. Returns the ends by the name of the item, and None
    where tern shows no text: of an answer that is not parsed yet, and of a page."""
    order = list(conversation.items)
    ends = [(name_of(item["id"]), item["end"]) for item in shown["items"]]
    if not folded:  # No row has what a folded turn holds.
        names = [name for name, _ in ends]
        # The newest are loaded first.
        expected = order[-len(names) :] if shown["older"] and names else order
        for found, wanted in itertools.zip_longest(names, expected, fillvalue="nothing"):
            if found != wanted:
                raise Invalid(f"tern has {found} where {wanted} belongs")
    for name, end in ends:
        item = conversation.items.get(name)
        if item is None:
            raise Invalid(f"tern showed {name}, which the conversation does not have")
        if end is not None and item.end is not None and not end.endswith(item.end):
            raise Invalid(f"tern showed {name} up to {end!r}, not {item.end!r}")
        if end is None and not folded and is_step(item):
            raise Invalid(f"tern showed the step {name} without what it holds")
    return dict(ends)


def name_of(identity):
    """The place of an item in its conversation, which its id ends with."""
    return identity.rpartition("~")[2]


def is_step(item):
    return item.page is None and not item.kind.endswith("_message")


def check_view(shown, conversation, ends):
    """Holds the rows in view against the conversation."""
    rows, bottom = shown["rows"], shown["top"] + shown["height"]
    if not rows:
        raise Invalid("tern showed no message")
    if rows[0]["top"] > shown["top"] + NEAR:
        raise Invalid(f"tern left {rows[0]['top'] - shown['top']:.0f} pixels blank at the top")
    for above, below in zip(rows, rows[1:]):
        gap = below["top"] - above["top"] - above["height"]
        if abs(gap) > NEAR:
            raise Invalid(f"tern drew two rows {gap:.0f} pixels apart")
    end = rows[-1]["top"] + rows[-1]["height"]
    if end < bottom - NEAR:
        raise Invalid(f"tern left {bottom - end:.0f} pixels blank at the bottom")

    order = list(conversation.items)
    held = [name_of(item) for row in rows for item in row["items"]]
    if not held or held[0] not in order:
        raise Invalid(f"tern showed {held[:1] or 'nothing'} of the conversation")
    first = order.index(held[0])
    if held != order[first : first + len(held)]:
        raise Invalid(f"tern showed {', '.join(held)}, not what follows {held[0]}")
    for row in rows:
        check_row(row, conversation, ends)


def check_row(row, conversation, ends):
    """Whether the row shows all of the items it holds."""
    least = 0
    for name in map(name_of, row["items"]):
        item = conversation.items[name]
        if item.page is not None:
            check_page(row, item.page, name)
        elif ends.get(name) is not None:
            least += item.least
        elif not is_step(item):  # A step shows its line alone until it is opened.
            raise Invalid(f"tern showed {name} without its text")
    if row["height"] < least:
        raise Invalid(f"tern drew {name} {row['height']:.0f} pixels tall, not {least} at least")
    if not row["whole"]:
        raise Invalid(f"tern showed {name} without all it holds")


def check_page(row, page, name):
    """Whether the page's picture holds all of it, from its first color to its last."""
    picture, height = row["page"], desktop_threads.PAGE_HEIGHT
    if picture is None:
        raise Invalid(f"tern showed something else in the place of the page {name}")
    if "lacks" in picture:
        raise Invalid(f"tern showed no picture of the page {name}: {picture['lacks']}")
    if abs(picture["height"] - height) > NEAR or row["height"] < height - NEAR:
        raise Invalid(
            f"tern drew the page {name} {picture['height']:.0f} pixels tall in a row of "
            f"{row['height']:.0f}, not {height}"
        )
    for side, colors in enumerate(picture["colors"]):
        expected = desktop_threads.page_colors(page, side, picture["every"])
        for at, wanted in enumerate(expected):
            found = colors[at] if at < len(colors) else "nothing"
            if wanted is not None and not is_near(found, wanted):
                raise Invalid(
                    f"tern's picture of the page {name} has {found} at {at * picture['every']:.0f} "
                    f"pixels down, not {bytes(wanted).hex()}: part of it is missing"
                )


def is_near(found, wanted):
    if len(found) != 8 or found[6:] != "ff":
        return False
    shown = bytes.fromhex(found[:6])
    return all(abs(one - other) <= NEAR_COLOR for one, other in zip(shown, wanted))


# --- How it scrolled --------------------------------------------------------


def check_steps(steps, pixels, frames):
    """Whether each frame went as far as the wheel turned for it, with every row whole."""
    if len(steps) != frames:
        raise Invalid(f"tern drew {len(steps)} frames of a scroll of {frames}")
    for number, step in enumerate(steps, 1):
        if step.missing:
            raise Invalid(
                f"tern drew frame {number} of {frames} with {step.missing} rows that did not show "
                "all they hold"
            )
        check_distance(step, pixels, f"{number} of {frames}")


def check_distance(step, pixels, which):
    if abs(step.moved - pixels) > NEAR:
        raise Invalid(
            f"tern moved the conversation {step.moved:.0f} pixels in frame {which}, not {pixels}"
        )


def check_back(before, after):
    """Whether the conversation is where it was: each scroll of a trace is undone by another."""
    places = [
        [(row["top"], row["items"]) for row in shown["rows"]]
        for shown in (before, after)
    ]
    same = len(places[0]) == len(places[1]) and all(
        one[1] == other[1] and abs(one[0] - other[0]) <= NEAR for one, other in zip(*places)
    )
    if not same:
        raise Invalid("tern came back to another place than the scroll started from")


# --- The numbers ------------------------------------------------------------


def percentile(samples, share):
    """The sample that `share` percent of them are at or under."""
    return sorted(samples)[max(0, -(-len(samples) * share // 100) - 1)]


def share_over(samples, limit):
    return sum(sample > limit for sample in samples) / len(samples)


def nanoseconds(milliseconds):
    return round(milliseconds * 1e6)


# What a pass is worth: the unit, and how it is read off the pass.
FRAMES = {
    "frame-median": ("ns", lambda taken: nanoseconds(statistics.median(taken.frames))),
    "frame-p95": ("ns", lambda taken: nanoseconds(percentile(taken.frames, 95))),
    "frame-p99": ("ns", lambda taken: nanoseconds(percentile(taken.frames, 99))),
    "frames-over-refresh": (
        "share",
        lambda taken: share_over(taken.frames, taken.view["refresh"]),
    ),
    "frames-late": ("share", lambda taken: share_over(taken.gaps, LATE * taken.view["refresh"])),
}
FIRST_VIEW = {"first-view": ("ns", lambda taken: nanoseconds(taken.first_view))}
OLDER_PAGE = {"older-page": ("ns", lambda taken: nanoseconds(statistics.median(taken.older_pages)))}


def workloads(conversation):
    """What is measured of the conversation, by the id of the workload."""
    found = {**FIRST_VIEW, **(OLDER_PAGE if conversation.reads else {}), **FRAMES}
    return {f"{conversation.name}/{name}": how for name, how in found.items()}


def measured(conversation, passes):
    """Each workload of the conversation by its id, with a sample of each pass, and the
    frames behind the samples."""
    found = {
        identity: {"unit": unit, "samples": [read(taken) for taken in passes]}
        for identity, (unit, read) in workloads(conversation).items()
    }
    for name, raw in (("frame-median", "frames"), ("frames-late", "gaps")):
        frames = [[nanoseconds(frame) for frame in getattr(taken, raw)] for taken in passes]
        found[f"{conversation.name}/{name}"]["frames"] = frames
    # Ten frames of a pass decide it, too few to call a build faster or slower by it.
    found[f"{conversation.name}/frame-p99"]["assessed"] = False
    return found
