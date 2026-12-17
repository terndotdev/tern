"""Reads the shapes serde gives a crate's types from its Rust source, and writes them as text.

It knows the Rust and the serde attributes tern's wire crates use, and raises
`Unreadable` on anything else instead of guessing. See docs/ci.md, "The wire
schema".

A shape is a tuple, whose first item names it:

    ("string",) ("bool",) ("json",) ("null",)
    ("number", "u64")
    ("option", shape) ("array", shape)
    ("map", key shape, value shape) ("tuple", (shape, ..))
    ("ref", "module::Type")
    ("object", (Field, ..))
    ("enum", tag, (Variant, ..))    tag: "" outside, None untagged, or the key
"""

import json
import re
from collections import namedtuple

import crate_size

HERE = "scripts/wire_schema.py"
READ, WRITE = "read", "written"

# `read_optional` and `write_optional`: the key may be missing. `skips_null`: it
# is missing in place of `null`. `reader`: the function that reads it by hand.
Field = namedtuple(
    "Field", "name aliases shape read_optional write_optional skips_null reader flatten"
)
# `payload` is None for a variant that holds nothing.
Variant = namedtuple("Variant", "name aliases payload other written")
# `directions` says which of READ and WRITE the type does. `by_hand` holds, for
# each direction an `impl` writes out, the names that code mentions.
Type = namedtuple("Type", "directions shape by_hand")
Method = namedtuple("Method", "takes gives")
Schema = namedtuple("Schema", "types methods texts versions")

# Macros that define types, and the shape each type they name has.
MACROS = {"string_id": ("string",)}

WRAPPERS = {"Box", "Cow", "Arc", "Rc"}
ARRAYS = {"Vec", "VecDeque", "BTreeSet", "HashSet"}
MAPS = {"BTreeMap", "HashMap", "Map"}
NUMBERS = {sign + size for sign in "iu" for size in ("8", "16", "32", "64", "size")}
NUMBERS |= {"f32", "f64", "Number"}
PLAIN = {
    "String": ("string",),
    "str": ("string",),
    "char": ("string",),
    "bool": ("bool",),
    "Value": ("json",),
    "RawValue": ("json",),
}

VISIBILITY = r"(?:pub\s*(?:\([^)]*\)\s*)?)?"
ATTRIBUTE = re.compile(r"\s*#\[")
DECLARATION = re.compile(rf"\s*{VISIBILITY}(struct|enum)\s+(?:r#)?(\w+)\s*")
FIELD = re.compile(rf"\s*{VISIBILITY}(?:r#)?(\w+)\s*:(?!:)")
BY_HAND = re.compile(r"\bimpl\b[^{};]*?\b(Serialize|Deserialize)\b(?:<[^>]*>)?\s+for\s+(\w+)[^{]*")
MACRO = re.compile(r"\bmacro_rules!\s*(\w+)\s*")
USE = re.compile(r"\buse\s+([^;]+);")
FUNCTION = re.compile(r"\bfn\s+(\w+)")
CONST = re.compile(r"\bpub\s+const\s+(\w+)\s*:\s*([^=;]+?)\s*=")
LITERAL = re.compile(r'\s*(?:r(#*)"(.*?)"\1|"((?:\\.|[^"\\])*)")', re.DOTALL)
# An RPC method's name, such as `server.getConfig` or `subscribeShell`.
METHOD = re.compile(r"[a-z]\w*(\.[a-z]\w*)+|subscribe[A-Z]\w*")
# A literal that may be a name on the wire, rather than a sentence.
NAME = re.compile(r"[A-Za-z_][\w./-]*")
DOC_TYPES = re.compile(r"`([^`]+)`")
DOC_TAKES = re.compile(r"\bTakes an? \[?`([^`]+)`")


class Unreadable(Exception):
    """Source this script cannot turn into a schema."""


class Module:
    """A file's text, with its comments and what only tests compile as spaces.

    `code` has its literals as spaces too, at the same offsets.
    """

    def __init__(self, name, path, source, code, spans):
        def spaces(text, start, end):
            return text[:start] + re.sub(r"[^\n]", " ", text[start:end]) + text[end:]

        def without_comment(token):
            text = token.group()
            return spaces(text, 0, len(text)) if text.startswith(("//", "/*")) else text

        self.name, self.path, self.source, self.code = name, path, source, code
        self.text = crate_size.TOKENS.sub(without_comment, source)
        for span in spans:
            self.code, self.text = spaces(self.code, *span), spaces(self.text, *span)
        self.macros = []
        for macro in list(MACRO.finditer(self.code)):
            end = crate_size.closing(self.code, macro.end()) + 1
            self.macros.append((macro.group(1), macro.start(), self.code[macro.end() : end]))
            self.code = spaces(self.code, macro.start(), end)
            self.text = spaces(self.text, macro.start(), end)
        # Where each function's and each hand-written impl's body is, outer ones
        # first: a type declared inside one is named after it.
        self.scopes = []
        for found in BY_HAND.finditer(self.code):
            end = crate_size.closing(self.code, found.end())
            self.scopes.append((found.end(), end, found.group(2)))
        for found in FUNCTION.finditer(self.code):
            at = found.end()
            while at < len(self.code) and self.code[at] not in "{;":
                at = crate_size.closing(self.code, at) + 1 if self.code[at] in "([" else at + 1
            if self.code[at : at + 1] == "{":
                self.scopes.append((at, crate_size.closing(self.code, at), found.group(1)))
        self.scopes.sort()
        self.uses = {}
        for use in USE.finditer(self.code):
            self.uses.update(use_names(use.group(1)))

    def scope(self, at):
        """The names of the functions and impls around `at`, outer ones first."""
        return [name for start, end, name in self.scopes if start < at < end]

    def fail(self, at, message):
        line = self.source.count("\n", 0, at) + 1
        raise Unreadable(f"{self.path}:{line}: {message}")


def split(code, start, end):
    """The spans between the commas of `code[start:end]` that are in no bracket."""
    depth, spans = 0, []
    for index in range(start, end):
        mark = code[index]
        if mark in "([{<":
            depth += 1
        elif mark in ")]}" or (mark == ">" and code[index - 1] not in "-="):
            depth -= 1
        elif mark == "," and depth == 0:
            spans.append((start, index))
            start = index + 1
    spans.append((start, end))
    return [(a, b) for a, b in spans if code[a:b].strip()]


def use_names(tree, prefix=""):
    """The names a `use` brings in, and the path of each."""
    tree = tree.strip()
    if tree.endswith("}"):
        head, inner = tree[:-1].split("{", 1)
        names = {}
        for start, end in split(inner, 0, len(inner)):
            names.update(use_names(inner[start:end], prefix + head.strip()))
        return names
    path, _, name = (prefix + tree).partition(" as ")
    path = re.sub(r"\s", "", path).removesuffix("::self")
    return {name.strip() or path.rsplit("::", 1)[-1]: path}


def literal(module, at):
    """The text of the string literal at `at`, or None when there is none."""
    found = LITERAL.match(module.text, at)
    if not found:
        return None
    if found.group(3) is None:
        return found.group(2)
    try:
        return json.loads(f'"{found.group(3)}"', strict=False)
    except ValueError:
        return found.group(3)  # An escape JSON does not have; the source names it as well.


def words(name):
    """A field's `snake_case` or a variant's `PascalCase`, as lower-case words."""
    if "_" in name or name.islower():
        return name.split("_")
    return [word.lower() for word in re.findall(r"[A-Z][^A-Z]*|^[^A-Z]+", name)]


def renamed(name, rule):
    if rule is None:
        return name
    parts = words(name)
    pascal = "".join(part[:1].upper() + part[1:] for part in parts)
    return {
        "lowercase": name.lower(),
        "UPPERCASE": name.upper(),
        "PascalCase": pascal,
        "camelCase": pascal[:1].lower() + pascal[1:],
        "snake_case": "_".join(parts),
        "SCREAMING_SNAKE_CASE": "_".join(parts).upper(),
        "kebab-case": "-".join(parts),
        "SCREAMING-KEBAB-CASE": "-".join(parts).upper(),
    }[rule]


class Reader:
    """Reads one crate, given as `{path: source}`."""

    def __init__(self, sources):
        read, tests = [], []
        for path, source in sorted(sources.items()):
            code = crate_size.blank(source)
            spans, modules = crate_size.test_code(path, source, code)
            tests += modules
            if spans is not None:
                read.append((path, source, code, spans))
        self.modules = {}
        for path, source, code, spans in read:
            if not crate_size.in_modules(path, tests):
                name = path.split("src/", 1)[1].removesuffix(".rs").replace("/", "::")
                name = "" if name == "lib" else name
                self.modules[name] = Module(name, path, source, code, spans)
        # Where each type is declared, then what it looks like: a type may name
        # one that comes after it.
        self.declared = {}
        for module in self.modules.values():
            self.declare(module)

    def declare(self, module):
        code, by_hand = module.code, {}
        for found in BY_HAND.finditer(code):
            end = crate_size.closing(code, found.end())
            direction = READ if found.group(1) == "Deserialize" else WRITE
            by_hand.setdefault(found.group(2), {})[direction] = (found.end(), end)
        for name, at, body in module.macros:
            if re.search(r"\b(Des|S)erialize\b", body) and name not in MACROS:
                module.fail(at, f"`{name}!` defines wire types; add it to MACROS in {HERE}")
        for name, shape in MACROS.items():
            for call in re.finditer(rf"\b{name}!\s*(?=[(\[{{])", code):
                end = crate_size.closing(code, call.end())
                for start, stop in split(code, call.end() + 1, end):
                    _, start = self.attributes(module, start)
                    key = self.key(module, code[start:stop].strip())
                    self.declared[key] = (module, {READ, WRITE}, {}, lambda shape=shape: shape)
        done = 0
        for attribute in ATTRIBUTE.finditer(code):
            if attribute.start() < done:
                continue
            attributes, done = self.attributes(module, attribute.start())
            declaration = DECLARATION.match(code, done)
            if not declaration:
                continue
            kind, name = declaration.groups()
            derived = {word for item in attributes["derive"] for word in re.findall(r"\w+", item)}
            directions = {READ} if "Deserialize" in derived else set()
            directions |= {WRITE} if "Serialize" in derived else set()
            hands = by_hand.pop(name, {})
            if directions or hands:
                key = self.key(module, "::".join([*module.scope(done), name]))
                if key in self.declared:
                    module.fail(done, f"a second wire type named `{name}` here; rename one")
                found = (module, done, kind, name, declaration.end(), attributes["serde"])
                self.declared[key] = (
                    module,
                    directions,
                    hands,
                    lambda found=found: self.declared_shape(*found),
                )
        for name, hands in by_hand.items():  # Types that derive nothing at all.
            if not re.search(rf"\b(struct|enum)\s+{name}\b", code):
                module.fail(min(hands.values())[0], f"`{name}` is not declared in this file")
            self.declared[self.key(module, name)] = (module, set(), hands, None)

    @staticmethod
    def key(module, name):
        return f"{module.name}::{name}" if module.name else name

    def attributes(self, module, at):
        """What the attributes at `at` say, and where the item after them starts."""
        found = {"derive": [], "serde": {}}
        while attribute := ATTRIBUTE.match(module.code, at):
            start = attribute.end()
            at = crate_size.closing(module.code, start - 1) + 1
            name = re.match(r"\s*(\w+)\s*", module.code[start:at]).group(0)
            inside = start + len(name) + 1
            if name.strip() == "derive":
                found["derive"].append(module.code[inside:at])
            elif name.strip() == "serde":
                end = crate_size.closing(module.code, inside - 1)
                for first, last in split(module.code, inside, end):
                    key = re.match(r"\s*(\w+)\s*(=)?", module.code[first:last])
                    value = literal(module, first + key.end()) if key.group(2) else True
                    if value is None or (not key.group(2) and key.end() < last - first):
                        module.fail(first, "this serde attribute's form is not known")
                    if key.group(1) == "alias":
                        found["serde"].setdefault("alias", []).append(value)
                    else:
                        found["serde"][key.group(1)] = value
            elif name.strip() == "cfg_attr":
                module.fail(start, "`cfg_attr` may change a wire type, which this cannot follow")
        return found, at

    def check(self, module, at, serde, known):
        for name in serde:
            if name not in known.split():
                module.fail(at, f"serde's `{name}` is not known here; teach {HERE} what it does")

    def resolve(self, module, path):
        """The key of the type `path` names in `module`, or None when it is not the crate's."""
        parts = path.split("::")
        if parts[0] in ("crate", "self", "super"):
            base = {"crate": "", "self": module.name}.get(
                parts[0], module.name.rpartition("::")[0]
            )
            parts = [part for part in base.split("::") if part] + parts[1:]
        elif len(parts) == 1:
            key = self.key(module, path)
            if key in self.declared:
                return key
            return self.resolve(module, module.uses[path]) if path in module.uses else None
        elif self.key(module, parts[0]) in self.modules:
            parts = (module.name.split("::") if module.name else []) + parts
        elif parts[0] in module.uses and module.uses[parts[0]].split("::")[0] != parts[0]:
            return self.resolve(module, "::".join([module.uses[parts[0]], *parts[1:]]))
        else:
            return None
        owner = self.modules.get("::".join(parts[:-1]))
        return self.resolve(owner, parts[-1]) if owner else None

    def shape(self, module, start, end):
        """The shape of the Rust type at `start`."""
        code = module.code
        text = re.match(r"\s*(?:&\s*)?(?:'\w+\s*)?(?:mut\s+)?", code[start:end])
        start += text.end()
        end = start + len(code[start:end].rstrip())
        if code[start] == "[":
            stop = code.rfind(";", start, end)
            return ("array", self.shape(module, start + 1, end - 1 if stop < 0 else stop))
        if code[start] == "(":
            items = split(code, start + 1, end - 1)
            if not items:
                return ("null",)
            return ("tuple", tuple(self.shape(module, *item) for item in items))
        path = re.match(r"(?:r#)?\w+(?:\s*::\s*\w+)*", code[start:end])
        if not path:
            module.fail(start, f"the type `{code[start:end]}` is not known")
        name = re.sub(r"\s", "", path.group())
        arguments = []
        if start + path.end() < end:
            arguments = [
                (a, b)
                for a, b in split(code, start + path.end() + 1, end - 1)
                if not code[a:b].strip().startswith("'")
            ]
        key = self.key(module, "::".join([*module.scope(start), name]))
        if key not in self.declared:
            key = self.resolve(module, name)
        last = name.rsplit("::", 1)[-1]
        if key and not arguments:
            return ("ref", key)
        inner = [self.shape(module, *argument) for argument in arguments]
        if not key:
            if last in WRAPPERS and len(inner) == 1:
                return inner[0]
            if last == "Option" and len(inner) == 1:
                return ("option", inner[0])
            if last in ARRAYS and len(inner) == 1:
                return ("array", inner[0])
            if last in MAPS and len(inner) == 2:
                return ("map", *inner)
            if not inner and last in PLAIN:
                return PLAIN[last]
            if not inner and last in NUMBERS:
                return ("number", last)
        module.fail(start, f"the type `{code[start:end].strip()}` has no known shape on the wire")

    def fields(self, module, start, end, rule, defaults):
        fields = []
        for start, end in split(module.code, start, end):
            attributes, start = self.attributes(module, start)
            serde = attributes["serde"]
            self.check(
                module,
                start,
                serde,
                "default rename alias flatten borrow deserialize_with skip_serializing_if",
            )
            found = FIELD.match(module.code, start)
            shape = self.shape(module, found.end(), end)
            reader, skip = serde.get("deserialize_with"), serde.get("skip_serializing_if")
            optional = shape[0] == "option"
            fields.append(
                Field(
                    name=serde.get("rename") or renamed(found.group(1), rule),
                    aliases=tuple(serde.get("alias", ())),
                    shape=shape,
                    read_optional=defaults or "default" in serde or (optional and not reader),
                    write_optional=skip is not None,
                    skips_null=optional and skip == "Option::is_none",
                    reader=reader and reader.rsplit("::", 1)[-1],
                    flatten="flatten" in serde,
                )
            )
        return ("object", tuple(fields))

    def payload(self, module, start, end, rule, defaults):
        """The shape of what follows a struct's or a variant's name."""
        start += len(module.code[start:end]) - len(module.code[start:end].lstrip())
        if start >= end or module.code[start] == ";":
            return None
        stop = crate_size.closing(module.code, start)
        if module.code[start] == "{":
            return self.fields(module, start + 1, stop, rule, defaults)
        if module.code[start] != "(":
            module.fail(start, "a type parameter or an explicit value has no known shape")
        items = []
        for first, last in split(module.code, start + 1, stop):
            attributes, first = self.attributes(module, first)
            self.check(module, first, attributes["serde"], "borrow")
            first = re.compile(rf"\s*{VISIBILITY}").match(module.code, first).end()
            items.append(self.shape(module, first, last))
        return items[0] if len(items) == 1 else ("tuple", tuple(items))

    def declared_shape(self, module, at, kind, name, start, serde):
        code = module.code
        if code[start] == "<":
            stop = code.index(">", start)
            if re.search(r"(?<!')\b\w", code[start + 1 : stop]):
                module.fail(start, "a generic type has no single shape on the wire")
            start = stop + 1
        if kind == "struct":
            # serde writes a struct of one unnamed field as that field, `transparent` or not.
            self.check(module, at, serde, "rename rename_all default tag transparent")
            shape = self.payload(
                module, start, len(code), serde.get("rename_all"), "default" in serde
            )
            if shape is None:
                return ("null",)
            if "transparent" in serde and shape[0] == "object":
                if len(shape[1]) != 1:
                    module.fail(at, "`transparent` is known here for one field only")
                return shape[1][0].shape
            if "tag" in serde:
                # serde writes the struct's own name under the tag, and does not look at it
                # when it reads the struct by itself.
                own = Variant(serde.get("rename") or name, (), None, False, True)
                tag = Field(
                    serde["tag"], (), ("enum", "", (own,)), True, False, False, None, False
                )
                return ("object", (tag, *shape[1]))
            return shape
        self.check(module, at, serde, "rename_all rename_all_fields tag untagged")
        variants = []
        opening = code.index("{", start)
        for first, last in split(code, opening + 1, crate_size.closing(code, opening)):
            attributes, first = self.attributes(module, first)
            own = attributes["serde"]
            self.check(module, first, own, "rename alias rename_all other skip_serializing")
            name = re.compile(r"\s*(?:r#)?(\w+)").match(code, first)
            variants.append(
                Variant(
                    name=own.get("rename") or renamed(name.group(1), serde.get("rename_all")),
                    aliases=tuple(own.get("alias", ())),
                    payload=self.payload(
                        module,
                        name.end(),
                        last,
                        own.get("rename_all") or serde.get("rename_all_fields"),
                        False,
                    ),
                    other="other" in own,
                    written="skip_serializing" not in own,
                )
            )
        tag = None if "untagged" in serde else serde.get("tag", "")
        return ("enum", tag, tuple(variants))

    def type(self, key):
        module, directions, hands, shape = self.declared[key]
        return Type(
            frozenset(directions | set(hands)),
            shape() if directions else None,
            self.by_hand(module, hands),
        )

    @staticmethod
    def by_hand(module, hands):
        """The names the code of each hand-written direction mentions, sorted."""
        names = {}
        for direction, (start, end) in hands.items():
            found = set()
            for text in LITERAL.finditer(module.text, start, end):
                value = literal(module, text.start())
                if NAME.fullmatch(value):
                    found.add(value)
            names[direction] = tuple(sorted(found))
        return names

    def consts(self):
        """The RPC methods, the other texts and the versions the crate's constants name."""
        methods, texts, versions = {}, set(), {}
        for module in self.modules.values():
            for const in CONST.finditer(module.code):
                name, kind = const.groups()
                if name.endswith("_VERSION") and kind in NUMBERS:
                    value = re.compile(r"\s*([\d_]+)\s*;").match(module.code, const.end())
                    if not value:
                        module.fail(const.start(), "a version is a plain number")
                    versions[self.key(module, name)] = int(value.group(1))
                if re.sub(r"'\w+\s*|\s", "", kind) != "&str":
                    continue
                value = literal(module, const.end())
                if value is None:
                    module.fail(const.start(), "a text constant is a plain string literal")
                if not METHOD.fullmatch(value):
                    texts.add(value)
                    continue
                if value in methods:
                    module.fail(const.start(), f"a second constant for the method {value}")
                methods[value] = self.method(module, const.start())
        return methods, texts, versions

    def method(self, module, at):
        """What a method takes and gives, as the links in its constant's comment say."""
        lines = []
        for line in reversed(module.source[: module.source.rfind("\n", 0, at) + 1].splitlines()):
            if not line.strip().startswith("///"):
                break
            lines.insert(0, line.strip()[3:].strip())
        doc = " ".join(lines)

        def types(text):
            for path in re.findall(r"\w+(?:::\w+)*", text):
                # `Type::Variant` and `Type::function` name the type before them.
                key = self.resolve(module, path) or self.resolve(module, path.rpartition("::")[0])
                if key:
                    yield key

        takes = [key for text in DOC_TAKES.findall(doc) for key in types(text)]
        gives = [key for text in DOC_TYPES.findall(doc) for key in types(text)]
        return Method(tuple(takes), tuple(sorted(set(gives) - set(takes))))


def read(sources):
    """The schema of the crate whose files under `src/` are `{path: source}`."""
    reader = Reader(sources)
    types = {key: reader.type(key) for key in sorted(reader.declared)}
    return Schema(types, *reader.consts())


# --- As text ----------------------------------------------------------------


def seen(field, direction):
    """Whether a field may be missing, and its shape, in one direction."""
    if direction == READ:
        return field.read_optional, field.shape
    return field.write_optional, field.shape[1] if field.skips_null else field.shape


def show(shape, directions=(READ,), indent=""):
    """A shape as text, much as TypeScript writes it."""
    kind = shape[0]
    if kind in ("number", "ref"):
        return shape[1]
    if kind == "option":
        return f"{show(shape[1], directions, indent)} | null"
    if kind == "array":
        return f"array<{show(shape[1], directions, indent)}>"
    if kind == "map":
        return f"map<{show(shape[1])}, {show(shape[2], directions, indent)}>"
    if kind == "tuple":
        return f"[{', '.join(show(item, directions, indent) for item in shape[1])}]"
    if kind == "object":
        inner = indent + "  "
        lines = [line for field in shape[1] for line in show_field(field, directions, inner)]
        return "\n".join(["{", *lines, indent + "}"]) if lines else "{}"
    if kind == "enum":
        lines = [show_variant(variant, directions, indent + "  ") for variant in shape[2]]
        tag = {None: "untagged ", "": ""}.get(shape[1], f'tagged by "{shape[1]}" ')
        return "\n".join([f"one of {tag}{{", *lines, indent + "}"])
    return kind


def show_field(field, directions, indent):
    note = f" (read by `{field.reader}`)" if field.reader else ""
    note += "".join(f' (or "{alias}")' for alias in field.aliases)
    name = "..." if field.flatten else field.name
    views = {}
    for direction in directions:
        views.setdefault(seen(field, direction), []).append(direction)
    for (optional, shape), used in views.items():
        line = f"{indent}{name}{'?' if optional and not field.flatten else ''}: "
        only = "" if len(views) == 1 else f" (as {used[0]})"
        yield line + show(shape, directions, indent) + only + note


def show_variant(variant, directions, indent):
    line = f'{indent}"{variant.name}"'
    line += "".join(f' or "{alias}"' for alias in variant.aliases)
    if variant.payload:
        line += f" {show(variant.payload, directions, indent)}"
    if variant.other:
        line += " and any other"
    return line if variant.written else f"{line} (never written)"


def render(schema):
    """The schema as the text of its snapshot."""
    lines = []
    for name, number in sorted(schema.versions.items()):
        lines.append(f"version {name} = {number}")
    if schema.methods:
        lines += ["", "# Methods, with the types their comments link"]
    for name, method in sorted(schema.methods.items()):
        line = f"method {name}"
        line += f" takes {', '.join(method.takes)}" if method.takes else ""
        line += f" gives {', '.join(method.gives)}" if method.gives else ""
        lines.append(line)
    if schema.texts:
        lines += ["", "# Other texts both sides know"]
    lines += [f"text {json.dumps(text, ensure_ascii=False)}" for text in sorted(schema.texts)]
    if schema.types:
        lines += ["", "# Types"]
    for key, found in sorted(schema.types.items()):
        directions = [way for way in (READ, WRITE) if way in found.directions]
        line = f"type {key} ({' and '.join(directions)})"
        derived = [way for way in directions if way not in found.by_hand]
        if derived:
            line += f" = {show(found.shape, derived)}"
        lines.append(line)
        for way, names in sorted(found.by_hand.items()):
            lines.append(f"  {way} by hand, naming: {' '.join(names) or 'nothing'}")
    return "\n".join(lines).strip() + "\n"
