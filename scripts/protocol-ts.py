#!/usr/bin/env python3
"""Generate the web client's TypeScript types: those of the protocol from the checked-in
wire schema, and those that cross to tern-state in the browser from tern-web's source."""

import argparse
import json
import re
import sys
from pathlib import Path

import wire_schema

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = Path("crates/protocol/schema/protocol.txt")
OUTPUT = Path("web/src/protocol/generated.ts")
STATE_SOURCE = Path("crates/web/src/wire.rs")
STATE_OUTPUT = Path("web/src/state/generated.ts")
PATH = r"[A-Za-z_]\w*(?:::[A-Za-z_]\w*)*"
METHOD = re.compile(rf"method ([\w.]+)(?: takes ({PATH}(?:, {PATH})*))?"
                    rf"(?: gives ({PATH}(?:, {PATH})*))?")
TYPE = re.compile(rf"type ({PATH}) \((read and written|read|written)\)(?: = (.+))?")
VERSION = re.compile(rf"version ({PATH}) = (\d+)")
FIELD_NAME = r"[\w]+(?:[./-][\w]+)*"
TOKEN = re.compile(rf'"(?:[^"\\\n]|\\.)*"|`[^`\n]+`|\.\.\.|{FIELD_NAME}(?![.\w/-]|::)|{PATH}|[^\s]')
EMPTY_RECORD = "Record<string, never>"
NUMBER = re.compile(r"(?:[iu](?:8|16|32|64|size)|f32|f64|Number)")
STRING = re.compile(r'".*"')


class InvalidSchema(ValueError):
    pass


def fail(line, message):
    raise InvalidSchema(f"{SCHEMA}:{line}: {message}")


def quote(value):
    return json.dumps(value, ensure_ascii=True)


def ts_name(name):
    return name.replace("::", "$")


def union(items):
    return " | ".join(dict.fromkeys(items)) or "never"


def intersects(items):
    return " & ".join(items)


def indent(text, spaces):
    return text.replace("\n", "\n" + " " * spaces)


def json_string(token, line):
    try:
        value = json.loads(token)
    except ValueError:
        fail(line, f"invalid string {token!r}")
    if not isinstance(value, str):
        fail(line, f"expected a string, got {token!r}")
    return value


class Shape:
    """Parse the shape text emitted by wire_schema.show, keeping token line numbers."""

    def __init__(self, lines, start, direction, references):
        self.tokens = [
            (match.group(), line)
            for line, text in enumerate(lines, start)
            for match in TOKEN.finditer(text)
        ]
        self.tokens.append(("<end>", start + len(lines) - 1))
        self.index = 0
        self.direction = direction
        self.references = references

    def peek(self):
        return self.tokens[self.index][0]

    def take(self, expected=None):
        token, line = self.tokens[self.index]
        if token == "<end>" or (expected is not None and token != expected):
            fail(line, f"expected {expected or 'a token'}, got {token!r}")
        self.index += 1
        return token, line

    def accept(self, token):
        if self.peek() == token:
            self.take()
            return True
        return False

    def literal(self):
        token, line = self.take()
        return json_string(token, line)

    def type(self):
        choices = [self.atom()]
        while self.accept("|"):
            self.take("null")
            choices.append("null")
        return union(choices)

    def atom(self):
        token, line = self.take()
        if token in ("string", "null"):
            return token
        if token == "bool":
            return "boolean"
        if token == "json":
            return "JsonValue"
        if NUMBER.fullmatch(token):
            return "number"
        if token in ("array", "map"):
            self.take("<")
            first = self.type()
            if token == "array":
                result = f"Array<{first}>"
            else:
                if first not in ("string", "number"):
                    fail(line, f"unsupported JSON map key {first!r}")
                self.take(",")
                result = f"Record<{first}, {self.type()}>"
            self.take(">")
            return result
        if token == "[":
            items = []
            if self.peek() != "]":
                items.append(self.type())
                while self.accept(","):
                    items.append(self.type())
            self.take("]")
            return "[" + ", ".join(items) + "]"
        if token == "{":
            return self.record()
        if token == "one":
            self.take("of")
            return self.enum()
        if re.fullmatch(PATH, token):
            self.references.append((token, line))
            return ts_name(token)
        fail(line, f"unknown shape {token!r}")

    def record(self):
        fields = []
        rest = []
        seen = set()
        while not self.accept("}"):
            name, line = self.take()
            optional = self.accept("?")
            self.take(":")
            value = self.type()
            direction, aliases, reader = None, [], None
            while self.accept("("):
                note, note_line = self.take()
                if note == "as" and direction is None:
                    direction, note_line = self.take()
                    if direction not in ("read", "written"):
                        fail(note_line, f"unknown field direction {direction!r}")
                elif note == "or":
                    aliases.append(self.literal())
                elif note == "read" and reader is None:
                    self.take("by")
                    reader, note_line = self.take()
                    if not reader.startswith("`"):
                        fail(note_line, "expected a reader name in backticks")
                else:
                    fail(note_line, f"unknown field annotation {note!r}")
                self.take(")")
            if direction is not None and direction != self.direction:
                continue
            if name == "...":
                rest.append(f"({value})")
                continue
            if STRING.fullmatch(name):
                name = json_string(name, line)
            elif not re.fullmatch(FIELD_NAME, name):
                fail(line, f"invalid field name {name!r}")
            if name in seen:
                fail(line, f"duplicate field {name!r}")
            seen.add(name)
            names = [name, *aliases] if self.direction == "read" else [name]
            mark = "?" if optional else ""
            properties = [f"{quote(key)}{mark}: {value};" for key in names]
            if len(properties) == 1 or optional:
                fields.extend(properties)
            else:
                rest.append("(" + union(f"{{ {prop} }}" for prop in properties) + ")")
        if fields:
            inline = " ".join(fields)
            if len(fields) <= 2 and len(inline) <= 65 and "\n" not in inline:
                record = "{ " + inline + " }"
            else:
                record = "{\n  " + "\n  ".join(indent(field, 2) for field in fields) + "\n}"
            rest.insert(0, record)
        return intersects(rest) if rest else EMPTY_RECORD

    def enum(self):
        untagged = self.accept("untagged")
        tag = None
        if self.accept("tagged"):
            self.take("by")
            tag = self.literal()
        self.take("{")
        variants = []
        while not self.accept("}"):
            name = self.literal()
            aliases = []
            while self.accept("or"):
                aliases.append(self.literal())
            payload = None
            if self.peek() not in ("}", "and", "(") and not STRING.fullmatch(self.peek()):
                payload = self.type()
            other = self.accept("and")
            if other:
                self.take("any")
                self.take("other")
            never_written = self.accept("(")
            if never_written:
                self.take("never")
                self.take("written")
                self.take(")")
            if never_written and self.direction == "written":
                continue

            names = [name, *aliases] if self.direction == "read" else [name]
            labels = union(quote(name) for name in names)
            if other and self.direction == "read":
                labels = union([labels, "string"])
            if tag is not None:
                discriminator = f"{{ {quote(tag)}: {labels}; }}"
                if payload is None or payload == EMPTY_RECORD:
                    variants.append(discriminator)
                else:
                    variants.append(f"({discriminator} & ({payload}))")
            elif untagged:
                variants.append(payload or "null")
            elif payload is None:
                variants.append(labels)
            else:
                variants.extend(f"{{ {quote(name)}: {payload}; }}" for name in names)
        return union(variants)

    def render(self):
        result = self.type()
        if self.peek() != "<end>":
            token, line = self.take()
            fail(line, f"unexpected token {token!r} after shape")
        return result


def generate(source, origin=SCHEMA):
    header = (
        f"// Generated by scripts/protocol-ts.py from {origin}. Do not edit.\n\n"
        "export type JsonValue = null | boolean | number | string | JsonValue[]"
        " | { [key: string]: JsonValue };"
    )
    versions, methods, shared_text, declarations, references = [], [], [], {}, []
    used_names = {"JsonValue", "ProtocolMethods", "PROTOCOL_TEXTS"}
    sections = (
        "# Methods, with the types their comments link",
        "# Other texts both sides know",
        "# Types",
    )

    def register(name, line):
        name = ts_name(name)
        if name in used_names:
            fail(line, f"duplicate TypeScript name {name!r}")
        used_names.add(name)
        return name

    lines = source.split("\n")
    section = -1
    index = 0
    while index < len(lines):
        text = lines[index]
        index += 1
        if not text or (index == 1 and text.startswith("# Generated by ")):
            continue
        if text in sections and sections.index(text) > section:
            section = sections.index(text)
            continue
        if section == -1 and (match := VERSION.fullmatch(text)):
            name, value = match.groups()
            versions.append(f"export const {register(name, index)} = {int(value)};")
        elif section == 0 and (match := METHOD.fullmatch(text)):
            name, takes, gives = match.groups()
            if any(name == method[0] for method in methods):
                fail(index, f"duplicate method {name!r}")

            def linked_types(names):
                refs = names.split(", ") if names else []
                references.extend((ref, index) for ref in refs)
                return union(map(ts_name, refs)) if refs else "void"

            methods.append((name, linked_types(takes), linked_types(gives)))
        elif section == 1 and text.startswith("text "):
            shared_text.append(quote(json_string(text[5:], index)))
        elif section == 2 and (match := TYPE.fullmatch(text)):
            name, directions, start = match.groups()
            alias = register(name, index)
            line = index
            # Shapes start on the declaration line and may have indented contents.
            # Top-level closing braces can appear by themselves.
            shape_lines = [start] if start is not None else []
            while index < len(lines) and (lines[index].startswith(" ") or lines[index] == "}"):
                shape_lines.append(lines[index])
                index += 1
            # The snapshot can name a hand-written implementation without its shape.
            # Only the schema's explicit annotation permits an opaque type.
            opaque = []
            while shape_lines and re.fullmatch(
                r"  (?:read|written) by hand, naming: .+", shape_lines[-1]
            ):
                opaque.append(shape_lines.pop())
            if shape_lines:
                written_by_hand = any(note.startswith("  written") for note in opaque)
                direction = "written" if "written" in directions and not written_by_hand else "read"
                value = Shape(shape_lines, line, direction, references).render()
            elif opaque and start is None:
                value = "unknown"
            else:
                fail(line, f"missing shape for {name!r}")
            comment = "// Shape is defined by hand in Rust.\n" if value == "unknown" else ""
            declarations[name] = f"{comment}export type {alias} = {value};"
        else:
            fail(index, f"unexpected schema line {text!r}")
    for name, line in references:
        if name not in declarations:
            fail(line, f"unknown shape or type reference {name!r}")
    if not declarations:
        fail(len(lines), "no schema types")
    parts = [header]
    if versions:
        parts.append("\n".join(versions))
    texts = ["export const PROTOCOL_TEXTS = [", *(f"  {value}," for value in shared_text), "] as const;"]
    table = ["export type ProtocolMethods = {"]
    table.extend(
        f"  {quote(name)}: {{ input: {takes}; result: {gives}; }};"
        for name, takes, gives in methods
    )
    table.append("};")
    # What crosses inside the page is no protocol, so it has neither.
    if origin == SCHEMA:
        parts += ["\n".join(texts), "\n".join(table)]
    groups = []
    previous_module = None
    for name, declaration in declarations.items():
        module = name.rpartition("::")[0]
        if module != previous_module:
            groups.append([])
        groups[-1].append(declaration)
        previous_module = module
    return "\n\n".join([*parts, *("\n".join(group) for group in groups)]) + "\n"


def protocol_types():
    return generate((ROOT / SCHEMA).read_text(encoding="utf-8"))


def state_types():
    source = (ROOT / STATE_SOURCE).read_text(encoding="utf-8")
    schema = wire_schema.read({STATE_SOURCE.as_posix(): source})
    return generate(wire_schema.render(schema), STATE_SOURCE)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if the generated file is stale")
    args = parser.parse_args()
    stale = False
    try:
        for path, types in ((OUTPUT, protocol_types), (STATE_OUTPUT, state_types)):
            output, generated = ROOT / path, types().encode("utf-8")
            if not args.check:
                output.parent.mkdir(parents=True, exist_ok=True)
                output.write_bytes(generated)
            elif not output.is_file() or output.read_bytes() != generated:
                stale = True
                print(f"{path} is stale. Run scripts/protocol-ts.py.", file=sys.stderr)
        return int(stale)
    except (InvalidSchema, wire_schema.Unreadable, OSError, UnicodeError) as error:
        print(error, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
