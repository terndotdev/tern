"""Counts a crate's non-test lines of Rust, for the budgets check-layers.py checks,
and finds what only tests compile, for check-schema.py and the globals
check-layers.py allows.

Every line of the `.rs` files under `src/` counts, comments and blank lines
included, except what only `cargo test` compiles: an item under `#[cfg(test)]`
(or `all(test, ..)`), and the files of a module declared that way. Code under
`any(test, feature = "testing")` counts, since other crates can turn it on.
"""

import os
import re

# Comments and literals, whose brackets and semicolons mean nothing.
TOKENS = re.compile(
    r"""//[^\n]*
      | /\*.*?\*/
      | \b[bc]?r(?P<hashes>\#*)".*?"(?P=hashes)
      | "(?:\\.|[^"\\])*"
      | '(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'\n])'""",
    re.DOTALL | re.VERBOSE,
)
NOT_NEWLINE = re.compile(r"[^\n]")
CFG = re.compile(r"#(!?)\[cfg\(")
ATTRIBUTE = re.compile(r"\s*#\[")
PATH = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
MODULE = re.compile(r"\s*(?:pub\s*(?:\([^)]*\)\s*)?)?mod\s+(?:r#)?(\w+)\s*;")
ITEM = re.compile(
    r"\s*(?:pub\b|(?:async|const|enum|extern|fn|impl|let|macro_rules|mod|static|struct|trait|type"
    r"|union|unsafe|use)\b)"
)
FIELD = re.compile(r"\s*(?:pub\s*(?:\([^)]*\)\s*)?)?(?:r#)?\w+\s*:(?!:)")


def blank(source):
    """`source` with its comments and literals as spaces, every line and offset kept."""
    return TOKENS.sub(lambda token: NOT_NEWLINE.sub(" ", token.group()), source)


def closing(code, start):
    """Where the bracket at `start` closes, or the end of a text that never closes it."""
    depth = 0
    for bracket in re.compile(r"[()\[\]{}]").finditer(code, start):
        depth += 1 if bracket.group() in "([{" else -1
        if depth == 0:
            return bracket.start()
    return len(code)


def only_for_tests(condition):
    """Whether a `cfg` condition holds only under `cargo test`."""
    condition = condition.strip()
    if condition == "test":
        return True
    if not condition.startswith("all("):
        return False
    parts, depth, start = [], 0, 4
    for index in range(4, len(condition)):
        mark = condition[index]
        if mark == "," and depth == 0 or index == len(condition) - 1:
            parts.append(condition[start:index])
            start = index + 1
        depth += (mark == "(") - (mark == ")")
    return any(only_for_tests(part) for part in parts)


def item_end(code, start):
    """Where the item, field or statement at `start` ends."""
    # A comma ends a field or an arm, but not an item, whose generics hold commas.
    item = ITEM.match(code, start) and not FIELD.match(code, start)
    index = start
    while index < len(code):
        mark = code[index]
        if mark in "([{":
            index = closing(code, index)
            if mark == "{":
                return index
        elif mark in ")]}":
            return index - 1  # The last field of a list without a trailing comma.
        elif mark == ";" or (mark == "," and not item):
            return index
        index += 1
    return len(code) - 1


def test_code(path, source, code):
    """What only tests compile in the file at `path`, whose `blank` text is `code`.

    Returns the spans of its test items, or None when the whole file is for
    tests, and the files and folders of its test modules.
    """
    folder, name = os.path.split(path)
    stem = name.removesuffix(".rs")
    inside = folder if stem in ("lib", "main", "mod") else os.path.join(folder, stem)
    spans, modules, done = [], [], 0
    for cfg in CFG.finditer(code):
        if cfg.start() < done:
            continue  # Inside an item already left out.
        bracket = closing(code, cfg.end() - 1)
        if not only_for_tests(code[cfg.end() : bracket]):
            continue
        if cfg.group(1):
            return None, modules + [inside]
        start = bracket + 2
        while attribute := ATTRIBUTE.match(code, start):
            start = closing(code, attribute.end() - 1) + 1
        done = item_end(code, start) + 1
        spans.append((cfg.start(), done))
        if module := MODULE.match(code, start):
            # `blank` took the path's text, so it is read from the source.
            if given := PATH.search(source, cfg.start(), start):
                modules.append(os.path.normpath(os.path.join(folder, given.group(1))))
            else:
                base = os.path.join(inside, module.group(1))
                modules += [base + ".rs", base]
    return spans, modules


def in_modules(path, modules):
    """Whether the file at `path` belongs to one of the test modules `test_code` found."""
    return path in modules or path.startswith(tuple(module + os.sep for module in modules))


def read(path):
    """The file's non-test lines, and the files and folders of its test modules."""
    with open(path, encoding="utf-8") as file:
        source = file.read()
    total = len(source.splitlines())
    if "cfg(" not in source:
        return total, []
    code = blank(source)
    spans, modules = test_code(path, source, code)
    if spans is None:
        return 0, modules
    return total - sum(code.count("\n", *span) + 1 for span in spans), modules


def files(crate):
    """The `.rs` files under `src/` of the crate at `crate`."""
    for folder, _, names in os.walk(os.path.join(crate, "src")):
        for name in names:
            if name.endswith(".rs"):
                yield os.path.join(folder, name)


def non_test_lines(crate):
    """The non-test lines of Rust under `src/` of the crate at `crate`."""
    counts, tests = {}, []
    for path in files(crate):
        counts[path], modules = read(path)
        tests += modules
    return sum(lines for path, lines in counts.items() if not in_modules(path, tests))


def non_test_code(crate):
    """The code of each file under `src/` of the crate at `crate` that not only tests compile.

    Comments, literals and the items for tests are spaces in it, and every line
    and offset is kept.
    """
    codes, tests = {}, []
    for path in files(crate):
        with open(path, encoding="utf-8") as file:
            source = file.read()
        code = blank(source)
        spans, modules = test_code(path, source, code)
        tests += modules
        if spans is None:
            continue
        for start, end in spans:
            code = code[:start] + NOT_NEWLINE.sub(" ", code[start:end]) + code[end:]
        codes[path] = code
    return {path: code for path, code in codes.items() if not in_modules(path, tests)}
