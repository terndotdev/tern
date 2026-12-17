#!/usr/bin/env python3
"""Keeps Claude Code from repeating CI's whole-workspace work (docs/ci.md).

A `PreToolUse` hook on Bash (.claude/settings.json). It reads the call on
standard input and denies a command that

- runs cargo build, check, clippy, test or nextest run on the whole workspace,
- sets RUSTFLAGS or a CARGO_PROFILE_ variable, which rebuilds every dependency,
- runs cargo clean,

and names scripts/verify instead. `TERN_FULL=1` set in the command lets it
through. It steers an agent; it is not a security boundary, so a command it
cannot read passes.
"""

import json
import re
import shlex
import sys

HINT = (
    " Run scripts/verify, which checks only the crates the change affects; CI checks the whole"
    " workspace (docs/ci.md). If this command is really needed, put TERN_FULL=1 in front of it."
)
BUILDS = {"build", "b", "check", "c", "clippy", "test", "t"}
# cargo's options that take the next word, when they come before its command.
CARGO_VALUES = {"-C", "-Z", "--color", "--config"}
# Commands and shell words that run the command after them.
WRAPPERS = {"!", "{", "caffeinate", "cargo-slot", "command", "do", "else", "elif", "env", "exec"}
WRAPPERS |= {"if", "nice", "nohup", "proxy", "rtk", "then", "time", "timeout", "until", "while"}
SHELLS = {"bash", "sh", "zsh"}
ASSIGNMENT = re.compile(r"([A-Za-z_]\w*)=(.*)", re.DOTALL)
HEREDOC = re.compile(r"(<<-?\s*(['\"]?)(\w+)\2[^\n]*\n).*?^\s*\3$", re.DOTALL | re.MULTILINE)


def simple_commands(command):
    """Yields the words of each command in a line, the text of heredocs and comments left out."""
    command = HEREDOC.sub(r"\1", command.replace("\\\n", " "))
    command = re.sub(r"^\s*#.*$", "", command, flags=re.MULTILINE)
    lexer = shlex.shlex(command, posix=True, punctuation_chars="();<>|&\n")
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    lexer.commenters = ""
    words = []
    for word in lexer:
        if word and all(mark in "();|&\n" for mark in word):
            yield words
            words = []
        else:
            words.append(word)
    yield words


def split_environment(words):
    """The variables set in front of a command, and the command without its wrappers."""
    variables, index = {}, 0
    wrapped = False
    while index < len(words):
        word = words[index]
        assignment = ASSIGNMENT.fullmatch(word)
        if assignment:
            variables[assignment.group(1)] = assignment.group(2)
        elif word.rsplit("/", 1)[-1] in WRAPPERS:
            wrapped = True
        elif not (wrapped and re.fullmatch(r"-.*|\d+(\.\d+)?[smhd]?", word)):
            break
        index += 1
    if words[index : index + 1] == ["export"]:
        for word in words[index + 1 :]:
            assignment = ASSIGNMENT.fullmatch(word)
            if assignment:
                variables[assignment.group(1)] = assignment.group(2)
    return variables, words[index:]


def cargo_problem(words):
    """Why `cargo <words>` is CI's work, or None."""
    while words and words[0][0:1] in ("-", "+"):
        words = words[2 if words[0] in CARGO_VALUES else 1 :]
    if not words:
        return None
    name, options = words[0], words[1:]
    if name == "clean":
        return "cargo clean throws away every build, and the next one starts over."
    if name == "nextest":
        while options and options[0].startswith("-"):
            options = options[1:]
        if options[:1] not in (["run"], ["r"]):
            return None
        name = "nextest run"
    elif name not in BUILDS:
        return None
    if "--" in options:
        options = options[: options.index("--")]
    # `--all` is cargo's old name for `--workspace`.
    if "--workspace" in options or "--all" in options:
        return f"cargo {name} on the whole workspace is CI's job."
    return None


def problem(command):
    """Why `command` is denied, or None."""
    try:
        commands = [split_environment(words) for words in simple_commands(command)]
    except ValueError:
        return None
    if any(variables.get("TERN_FULL") == "1" for variables, _ in commands):
        return None
    for variables, words in commands:
        for name in variables:
            if name == "RUSTFLAGS" or name.startswith("CARGO_PROFILE_"):
                return f"{name} builds every dependency again for this one command."
        found = None
        tool = words[0].rsplit("/", 1)[-1] if words else ""
        if tool == "cargo":
            found = cargo_problem(words[1:])
        elif tool in SHELLS:
            # `bash -lc '<command>'`
            for option, script in zip(words[1:], words[2:]):
                if re.fullmatch(r"-\w*c", option):
                    found = problem(script)
                    break
        if found:
            return found
    return None


def main():
    try:
        command = json.load(sys.stdin)["tool_input"]["command"]
    except (ValueError, KeyError, TypeError):
        return
    reason = problem(command) if isinstance(command, str) else None
    if reason:
        decision = {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason + HINT,
        }
        print(json.dumps({"hookSpecificOutput": decision}))


if __name__ == "__main__":
    main()
