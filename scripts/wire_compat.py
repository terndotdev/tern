"""Says what an older peer can no longer follow after a change to a wire schema.

A type that is read must still take what an older peer writes, and a type that
is written must still hold what an older peer reads. Beyond that, nothing that
was there may go: a field or a variant that is removed or renamed is a problem
even when the older peer would not miss it, since tern cannot know.

What may change: a new optional field, a new field an older peer ignores, a new
variant, method or type, and a Rust name that is not on the wire, such as a
type's. See docs/ci.md, "The wire schema".
"""

from wire_schema import READ, WRITE, seen, show

# A number on the wire is the same whatever Rust type holds it, as long as it fits.
INTEGERS = {
    sign + size: (-(2 ** (bits - 1)), 2 ** (bits - 1)) if sign == "i" else (0, 2**bits)
    for sign in "iu"
    for size, bits in (("8", 8), ("16", 16), ("32", 32), ("64", 64), ("size", 64))
}


class Comparison:
    """Compares two schemas of one crate. `old` and `new` are `wire_schema.Schema`s."""

    def __init__(self, old, new):
        self.old, self.new = old, new
        # Pairs of types being compared: a type that holds itself is not followed again.
        self.assumed = set()

    def types(self):
        """`{old type: [problem, ..]}` for the types that have any."""
        problems = {}
        added = [key for key in self.new.types if key not in self.old.types]
        for key in self.old.types:
            if key in self.new.types:
                found = self.named(key, key)
            elif any(self.replaces(key, other) for other in added):
                continue
            else:
                found = ["was removed"]
            if found:
                problems[key] = found
        return problems

    def replaces(self, key, other):
        """Whether the new type `other` is the old type `key` under another name or module."""
        if self.named(key, other):
            return False
        same_name = key.rsplit("::", 1)[-1] == other.rsplit("::", 1)[-1]
        return same_name or not Comparison(self.new, self.old).named(other, key)

    def named(self, key, other):
        """The problems with the old type `key` being the new type `other`."""
        old, new = self.old.types[key], self.new.types[other]
        problems = []
        for way in (READ, WRITE):
            if way in old.directions and way not in new.directions:
                problems.append(f"is no longer {way}")
            elif way in old.directions:
                self.assumed.clear()
                problems += [p for p in self.entry(way, old, new) if p not in problems]
        return problems

    def entry(self, way, old, new):
        if way not in old.by_hand and way not in new.by_hand:
            return self.shape(way, old.shape, new.shape)
        # Nothing but the names in it tells what hand-written code takes.
        names = new.by_hand[way] if way in new.by_hand else self.names(self.new, new.shape)
        had = old.by_hand[way] if way in old.by_hand else self.names(self.old, old.shape)
        return [f'`{name}` is gone from what is {way} by hand' for name in had if name not in names]

    def names(self, schema, shape):
        """The names a shape puts on the wire itself, without those of the types it names."""
        if shape[0] == "object":
            return [field.name for field in self.fields(schema, READ, shape)[0]]
        if shape[0] == "enum":
            return [variant.name for variant in shape[2] if not variant.other]
        return []

    def shape(self, way, old, new, at=""):
        """The problems with the old shape being the new one, at a path inside the type."""
        here = f"`{at}` " if at else ""
        if old[0] == "ref" or new[0] == "ref":
            if old == new and new[1] in self.new.types:
                return []  # Compared by itself.
            if (old, new) in self.assumed:
                return []
            self.assumed.add((old, new))
            entries = [
                schema.types[shape[1]] if shape[0] == "ref" else None
                for schema, shape in ((self.old, old), (self.new, new))
            ]
            by_hand = [entry is not None and way in entry.by_hand for entry in entries]
            if any(by_hand):
                if all(entries):
                    return [here + problem for problem in self.entry(way, *entries)]
                return [f"{here}changed from {show(old)} to {show(new)}"]
            old = entries[0].shape if entries[0] else old
            new = entries[1].shape if entries[1] else new
            # A type only the other direction derives has no shape in this one.
            if old is None or new is None:
                return [f"{here}changed to a type that is not {way}"]
            return self.shape(way, old, new, at)
        if old[0] == "option" or new[0] == "option":
            problems = []
            if way == READ and new[0] != "option":
                problems = [f"{here}no longer takes null"]
            if way == WRITE and old[0] != "option":
                problems = [f"{here}may now be null"]
            inner = [shape[1] if shape[0] == "option" else shape for shape in (old, new)]
            return problems + self.shape(way, *inner, at)
        if old[0] != new[0]:
            return [f"{here}changed from {brief(old)} to {brief(new)}"]
        if old[0] == "number":
            wide, narrow = (new, old) if way == READ else (old, new)
            if not fits(narrow[1], wide[1]):
                return [f"{here}changed from {old[1]} to {new[1]}"]
            return []
        if old[0] == "array":
            return self.shape(way, old[1], new[1], f"{at}[]")
        if old[0] == "map":
            keys = self.shape(way, old[1], new[1], f"{at}{{key}}")
            return keys + self.shape(way, old[2], new[2], f"{at}{{}}")
        if old[0] == "tuple":
            if len(old[1]) != len(new[1]):
                return [f"{here}changed from {len(old[1])} items to {len(new[1])}"]
            return [
                problem
                for index, pair in enumerate(zip(old[1], new[1]))
                for problem in self.shape(way, *pair, f"{at}[{index}]")
            ]
        if old[0] == "object":
            return self.object(way, old, new, at)
        if old[0] == "enum":
            return self.enum(way, old, new, at)
        return []

    def fields(self, schema, way, shape):
        """An object's fields, those of the structs it flattens included, and the other
        shapes it flattens, such as an enum."""
        fields, rest = [], []
        for field in shape[1]:
            if not field.flatten:
                fields.append(field)
                continue
            inner, optional = field.shape, False
            while inner[0] in ("option", "ref"):
                if inner[0] == "ref":
                    entry = schema.types[inner[1]]
                    if way in entry.by_hand or entry.shape is None:
                        break
                    inner = entry.shape
                else:
                    inner, optional = inner[1], True
            if inner[0] != "object":
                rest.append(field.shape)
                continue
            within, others = self.fields(schema, way, inner)
            rest += others
            fields += [
                field._replace(
                    read_optional=field.read_optional or optional,
                    write_optional=field.write_optional or optional,
                )
                for field in within
            ]
        return fields, rest

    def object(self, way, old, new, at):
        (had, had_rest), (has, has_rest) = (
            self.fields(self.old, way, old),
            self.fields(self.new, way, new),
        )
        taken = {name: field for field in has for name in (field.name, *field.aliases)}
        written = {field.name: field for field in has}
        dot = f"{at}." if at else ""
        problems, kept = [], set()
        for field in had:
            names = (field.name, *field.aliases) if way == READ else (field.name,)
            for name in names:
                now = (taken if way == READ else written).get(name)
                if now is None:
                    problems.append(f"`{dot}{name}` is no longer {way}")
                    continue
                kept.add(now.name)
                if name != field.name:
                    continue
                (was_optional, was), (is_optional, shape) = seen(field, way), seen(now, way)
                if way == READ and was_optional and not is_optional:
                    problems.append(f"`{dot}{name}` is now required")
                if way == WRITE and is_optional and not was_optional:
                    problems.append(f"`{dot}{name}` may now be left out")
                if field.reader and not now.reader:
                    problems.append(
                        f"`{dot}{name}` is no longer read by `{field.reader}`, "
                        "which may take more than its type"
                    )
                problems += self.shape(way, was, shape, dot + name)
        if way == READ:
            problems += [
                f"`{dot}{field.name}` is new and required"
                for field in has
                if field.name not in kept and not field.read_optional
            ]
        for index, was in enumerate(had_rest):
            if index >= len(has_rest):
                problems.append(f"`{dot}...` no longer holds {show(was)}")
            else:
                problems += self.shape(way, was, has_rest[index], f"{dot}...")
        if way == READ:
            problems += [
                f"`{dot}...` is new and required: {show(shape)}"
                for shape in has_rest[len(had_rest) :]
                if shape[0] != "option"
            ]
        return problems

    def enum(self, way, old, new, at):
        here = f"`{at}` " if at else ""
        if old[1] != new[1]:
            return [f"{here}changed how its variants are told apart"]
        tag = old[1]
        had, has = (
            [variant for variant in shape[2] if way == READ or variant.written]
            for shape in (old, new)
        )
        problems = []
        for variant in had:
            if way == READ and variant.other:
                if not any(other.other for other in has):
                    problems.append(f"{here}no longer takes a variant it does not know")
                continue
            if tag is None:
                candidates, names = has, [None]
            else:
                names = (variant.name, *variant.aliases) if way == READ else (variant.name,)
            for name in names:
                if tag is not None:
                    candidates = [
                        other
                        for other in has
                        if other.name == name or (way == READ and name in other.aliases)
                    ]
                if not candidates:
                    problems.append(f'{here}variant "{name}" is no longer {way}')
                    continue
                # Several variants may share a name, and an untagged one has none.
                label = "" if tag is None else f'"{name}"'
                tries = [
                    self.payload(way, tag, variant, other, f"{at}{label}") for other in candidates
                ]
                if all(tries):
                    problems += min(tries, key=len)
        return problems

    def payload(self, way, tag, old, new, at):
        # A tag inside the object makes a variant that holds nothing an empty object.
        nothing = ("object", ()) if tag else ("null",)
        if not tag and (old.payload is None) != (new.payload is None):
            return [f"`{at}` " + ("now holds" if new.payload else "no longer holds") + " a value"]
        return self.shape(way, old.payload or nothing, new.payload or nothing, at)

    def methods(self):
        """`{method: [problem, ..]}` for the methods that have any."""
        problems = {}
        for name, old in self.old.methods.items():
            new = self.new.methods.get(name)
            if new is None:
                problems[name] = ["was removed"]
                continue
            # A type its comment no longer links, with no other in its place, is prose.
            found = [
                f"{verb} {', '.join(now)} in place of {key}"
                for verb, was, now in (
                    ("takes", old.takes, new.takes),
                    ("gives", old.gives, set(new.gives) - set(old.gives)),
                )
                for key in was
                if now and key not in new.takes + new.gives
                if not any(self.follows(key, other) for other in now)
            ]
            if found:
                problems[name] = found
        return problems

    def follows(self, key, other):
        return not self.named(key, other)

    def texts(self):
        return sorted(self.old.texts - self.new.texts)


def brief(shape):
    """A shape in a few words."""
    words = {"object": "an object", "enum": "an enum", "null": "nothing"}
    return words.get(shape[0]) or show(shape)


def fits(narrow, wide):
    if narrow == wide or wide in ("f64", "Number"):
        return True
    if narrow not in INTEGERS or wide not in INTEGERS:
        return False
    return INTEGERS[wide][0] <= INTEGERS[narrow][0] and INTEGERS[narrow][1] <= INTEGERS[wide][1]


def reach(schema, roots):
    """The types `roots` name, and those they name in turn."""
    found, todo = set(), list(roots)

    def refs(shape):
        if not isinstance(shape, tuple):
            return
        if shape[:1] == ("ref",):
            todo.append(shape[1])
            return
        for item in shape:
            refs(item)

    while todo:
        key = todo.pop()
        if key not in found and key in schema.types:
            found.add(key)
            refs(schema.types[key].shape)
    return found


def only_under(schema, root):
    """The types only `root` leads to, itself included."""
    under = reach(schema, [root])
    return under - reach(schema, set(schema.types) - under)
