#!/usr/bin/env python3
"""Defines and validates the named CI groups for tern-server's differential harnesses.

Single source of truth for how the `#[ignore]` tests in `crates/server/tests/own*.rs`
(excluding `measure`) are grouped into CI matrix jobs and ordered longest-first on each
runner (`scripts/run-harnesses.sh`, `.github/workflows/ci.yml`, `docs/ci.md`).

usage: scripts/harness-groups.py [--check]
       scripts/harness-groups.py --list-groups
       scripts/harness-groups.py --select [--group <name>] [--sources <path>] [filter...]
"""

import argparse
from collections import Counter
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TESTS_DIR = ROOT / "crates" / "server" / "tests"
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"

IGNORED = re.compile(
    r"#\[ignore\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)"
)

# Each named group becomes one `harnesses (<group>)` job in `.github/workflows/ci.yml`.
# Keep groups cohesive by domain and balanced around ~70-80 s wall clock at 2 tests at a
# time so no single group slows CI down. Every non-`measure` ignored test in
# `crates/server/tests/own*.rs` must appear in exactly one group.
GROUPS = {
    "turns & sessions": (
        "own_turns::differential",
        "own_codex::differential",
        "own_codex::rust_client",
        "own_codex::rust_controls",
        "own_codex::rust_sessions",
        "own_claude::node_pipe",
        "own_claude::differential",
        "own_claude::differential_rust",
        "own_turns::launch_titles",
        "own_turns::idle_release",
        "own_manual_continuation::differential",
        "own_fresh::differential",
        "own_switch::differential",
    ),
    "steering & commands": (
        "own_commands::differential",
        "own_steering::differential",
    ),
    "requests & limits": (
        "own_limit_recovery::differential",
        "own_limit_stop::differential",
        "own_requests::differential",
        "own_usage_limits::differential",
        "own_providers::differential",
    ),
    "threads & forks": (
        "own_forks::differential",
        "own_legacy_import::differential",
        "own_projects::differential",
        "own_threads::differential",
        "own_imports::differential",
        "own_side_chats::differential",
    ),
    "thread & shell reads": (
        "own_thread_reads::differential",
        "own_shell_reads::differential",
    ),
    "agents & mcp": (
        "own_agent_threads::differential",
        "own_agent_tools::differential",
        "own_delegation::differential",
        "own_mcp_sessions::differential",
        "own_subagents::differential",
    ),
    "restart recovery": (
        "own_restart_note::differential",
        "own_recovery::differential",
    ),
    "background & schedules": (
        "own_scheduled_tasks::differential",
        "own_pull_request_watch::differential",
        "own_background_work::differential",
    ),
    "git & checkpoints": (
        "own_tracked_folders::differential",
        "own_source_control::differential",
        "own_vcs::differential",
        "own_git_actions::differential",
        "own_titles::differential",
        "own_checkpoints::differential",
        "own_rollback::differential",
    ),
    "workspace & assets": (
        "own_rendered_files::differential",
        "own_composer_context::differential",
        "own_devices::differential",
        "own_attachments::differential",
        "own_documents::differential",
        "own_workspace::automatic_settlement",
        "own_workspace::tracked_folder_launch_and_settlement",
        "own_workspace::worktree_launches",
        "own_workspace::terminals",
        "own_terminals::differential",
    ),
}

# How long each harness took on CI's runners two at a time (seconds; an unlisted test
# counts 30). Each runner runs its group longest first so the short tests fill in beside
# the long. Update this table when a harness grows or a new one is added.
TAKES = {
    "own_agent_threads::differential": 76,
    "own_commands::differential": 76,
    "own_limit_recovery::differential": 58,
    "own_limit_stop::differential": 74,
    "own_thread_reads::differential": 74,
    "own_scheduled_tasks::differential": 60,
    "own_steering::differential": 54,
    "own_forks::differential": 52,
    "own_side_chats::differential": 34,
    "own_restart_note::differential": 52,
    "own_recovery::differential": 51,
    "own_requests::differential": 50,
    "own_shell_reads::differential": 50,
    "own_turns::differential": 46,
    "own_pull_request_watch::differential": 40,
    "own_rendered_files::differential": 36,
    "own_tracked_folders::differential": 36,
    "own_background_work::differential": 33,
    "own_manual_continuation::differential": 32,
    "own_composer_context::differential": 30,
    "own_source_control::differential": 30,
    "own_agent_tools::differential": 28,
    "own_fresh::differential": 28,
    "own_legacy_import::differential": 28,
    "own_mcp_sessions::differential": 26,
    "own_projects::differential": 25,
    "own_vcs::differential": 25,
    "own_devices::differential": 24,
    "own_subagents::differential": 24,
    "own_delegation::differential": 20,
    "own_threads::differential": 24,
    "own_git_actions::differential": 22,
    "own_titles::differential": 30,
    "own_imports::differential": 22,
    "own_codex::differential": 15,
    "own_codex::rust_client": 1,
    "own_codex::rust_sessions": 1,
    "own_checkpoints::differential": 21,
    "own_rollback::differential": 21,
    "own_switch::differential": 18,
    "own_attachments::differential": 16,
    "own_usage_limits::differential": 12,
    "own_documents::differential": 10,
    "own_turns::launch_titles": 10,
    "own_workspace::automatic_settlement": 10,
    "own_workspace::tracked_folder_launch_and_settlement": 4,
    "own_turns::idle_release": 6,
    "own_workspace::worktree_launches": 6,
    "own_workspace::terminals": 5,
    "own_terminals::differential": 10,
}

DEFAULT_TAKES = 30


def takes(test_id):
    return TAKES.get(test_id, DEFAULT_TAKES)


def estimate_wall(tests, workers=2):
    slots = [0] * workers
    for test_id in sorted(sorted(tests), key=takes, reverse=True):
        slot = slots.index(min(slots))
        slots[slot] += takes(test_id)
    return max(slots, default=0)


def discover_harnesses(tests_dir=TESTS_DIR):
    """Returns sorted `(target, test)` pairs for every non-`measure` ignored test."""
    return [
        (source.stem, test)
        for source in sorted(tests_dir.glob("own*.rs"))
        for test in IGNORED.findall(source.read_text(encoding="utf-8"))
        if test != "measure"
    ]


def strip_yaml_comment(text):
    in_single = False
    in_double = False
    escaped = False
    for index, ch in enumerate(text):
        if escaped:
            escaped = False
            continue
        if in_double and ch == "\\":
            escaped = True
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == "#" and not in_single and not in_double:
            if index == 0 or text[index - 1].isspace():
                return text[:index].rstrip()
    return text.rstrip()


def unquote_yaml_scalar(value):
    value = strip_yaml_comment(value).strip()
    if len(value) >= 2 and value[0] == '"' and value[-1] == '"':
        return value[1:-1].replace('\\"', '"').replace("\\\\", "\\")
    if len(value) >= 2 and value[0] == "'" and value[-1] == "'":
        return value[1:-1].replace("''", "'")
    return value


def parse_flow_list(text):
    inner = text.strip()
    if not (inner.startswith("[") and inner.endswith("]")):
        raise ValueError(f"expected YAML flow list, got {text!r}")
    inner = inner[1:-1].strip()
    if not inner:
        return []
    items = []
    current = []
    in_single = False
    in_double = False
    escaped = False
    for ch in inner:
        if escaped:
            current.append(ch)
            escaped = False
            continue
        if in_double and ch == "\\":
            current.append(ch)
            escaped = True
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
            current.append(ch)
        elif ch == '"' and not in_single:
            in_double = not in_double
            current.append(ch)
        elif ch == "," and not in_single and not in_double:
            items.append(unquote_yaml_scalar("".join(current)))
            current = []
        else:
            current.append(ch)
    items.append(unquote_yaml_scalar("".join(current)))
    return items


def read_workflow_harness_config(workflow=WORKFLOW):
    """Reads `jobs.harnesses.strategy.matrix.group` and `save-if` group from ci.yml."""
    lines = workflow.read_text(encoding="utf-8").splitlines()
    stack = []
    groups = None
    save_if_groups = []
    in_group_seq = False
    group_indent = None

    for raw in lines:
        cleaned = strip_yaml_comment(raw)
        if not cleaned.strip():
            continue
        indent = len(cleaned) - len(cleaned.lstrip(" "))
        stripped = cleaned.lstrip(" ")

        if in_group_seq:
            if indent >= group_indent and stripped.startswith("- "):
                item = stripped[2:].strip()
                groups.append(unquote_yaml_scalar(item))
                continue
            in_group_seq = False

        while stack and indent <= stack[-1][0]:
            stack.pop()

        if stripped.startswith("- "):
            content = stripped[2:].strip()
            if ":" in content:
                key, _, value = content.partition(":")
                key = key.strip()
                value = value.strip()
                path = tuple(k for _, k in stack)
                if path[:2] == ("jobs", "harnesses") and key == "save-if":
                    save_if_groups.extend(
                        re.findall(r"matrix\.group\s*==\s*['\"]([^'\"]+)['\"]", value)
                    )
            continue

        if ":" not in stripped:
            continue
        key, _, value = stripped.partition(":")
        key = key.strip()
        value = value.strip()
        path = tuple(k for _, k in stack) + (key,)

        if path == ("jobs", "harnesses", "strategy", "matrix", "group"):
            if value:
                groups = parse_flow_list(value)
            else:
                groups = []
                in_group_seq = True
                group_indent = indent
        elif path[:2] == ("jobs", "harnesses") and key == "save-if":
            save_if_groups.extend(
                re.findall(r"matrix\.group\s*==\s*['\"]([^'\"]+)['\"]", value)
            )

        stack.append((indent, key))

    return groups, save_if_groups


def validate(tests_dir=TESTS_DIR, workflow=WORKFLOW, check_workflow=True):
    """Returns `(discovered, problems)` for the harness groups and workflow matrix."""
    discovered = discover_harnesses(tests_dir)
    discovered_ids = {f"{target}::{test}" for target, test in discovered}
    problems = []

    assigned = []
    for group, tests in GROUPS.items():
        if not group or group.strip() != group:
            problems.append(f"invalid group name: {group!r}")
        if not tests:
            problems.append(f"group {group!r} has no harnesses")
        for test_id in tests:
            assigned.append((test_id, group))

    counts = Counter(test_id for test_id, _ in assigned)
    for test_id, count in sorted(counts.items()):
        if count > 1:
            where = [group for tid, group in assigned if tid == test_id]
            problems.append(f"{test_id} is listed {count} times ({', '.join(where)})")

    assigned_ids = set(counts)
    for test_id in sorted(discovered_ids - assigned_ids):
        problems.append(
            f"{test_id} is not assigned to any group in scripts/harness-groups.py"
        )
    for test_id in sorted(assigned_ids - discovered_ids):
        problems.append(
            f"{test_id} is listed in scripts/harness-groups.py but does not exist in {tests_dir.relative_to(ROOT) if tests_dir.is_relative_to(ROOT) else tests_dir}"
        )

    for test_id in sorted(set(TAKES) - discovered_ids):
        problems.append(
            f"{test_id} is listed in TAKES in scripts/harness-groups.py but does not exist"
        )

    if check_workflow:
        workflow_groups, save_if_groups = read_workflow_harness_config(workflow)
        expected_groups = list(GROUPS)
        if workflow_groups is None:
            problems.append(
                f"{workflow.name}: could not find jobs.harnesses.strategy.matrix.group"
            )
        else:
            wf_counts = Counter(workflow_groups)
            for group, count in sorted(wf_counts.items()):
                if count > 1:
                    problems.append(
                        f"{workflow.name}: matrix.group lists {group!r} {count} times"
                    )
            for group in expected_groups:
                if group not in wf_counts:
                    problems.append(
                        f"{workflow.name}: matrix.group is missing {group!r}"
                    )
            for group in workflow_groups:
                if group not in GROUPS:
                    problems.append(
                        f"{workflow.name}: matrix.group has unknown group {group!r}"
                    )
            if set(workflow_groups) == set(expected_groups) and len(workflow_groups) == len(expected_groups) and workflow_groups != expected_groups:
                problems.append(
                    f"{workflow.name}: matrix.group order differs from scripts/harness-groups.py"
                )

        if len(save_if_groups) != 1:
            problems.append(
                f"{workflow.name}: harnesses rust-cache save-if must pin exactly one matrix.group"
            )
        elif save_if_groups[0] not in GROUPS:
            problems.append(
                f"{workflow.name}: harnesses save-if references unknown group {save_if_groups[0]!r}"
            )

    return discovered, problems


def print_problems(problems):
    print("Harness groups (docs/ci.md):", file=sys.stderr)
    for problem in problems:
        print(f"  {problem}", file=sys.stderr)


def cmd_check(args):
    discovered, problems = validate(
        tests_dir=args.tests_dir,
        workflow=args.workflow,
        check_workflow=not args.no_workflow,
    )
    if problems:
        print_problems(problems)
        return 1
    max_wall = max(estimate_wall(tests) for tests in GROUPS.values())
    print(
        f"Harness groups: {len(discovered)} harnesses across {len(GROUPS)} groups "
        f"(est. max wall {max_wall} s at 2 jobs)."
    )
    return 0


def cmd_list_groups(args):
    _, problems = validate(
        tests_dir=args.tests_dir,
        workflow=args.workflow,
        check_workflow=not args.no_workflow,
    )
    if problems:
        print_problems(problems)
        return 1
    width = max(len(name) for name in GROUPS)
    for name, tests in GROUPS.items():
        total = sum(takes(test_id) for test_id in tests)
        wall = estimate_wall(tests)
        targets = len({test_id.split("::", 1)[0] for test_id in tests})
        print(
            f"{name:<{width}}  {len(tests):2d} tests ({targets} targets)  "
            f"sum {total:3d} s  est. {wall:2d} s @ 2 jobs"
        )
    return 0


def cmd_select(args):
    discovered, problems = validate(
        tests_dir=args.tests_dir,
        workflow=args.workflow,
        check_workflow=not args.no_workflow,
    )
    if problems:
        print_problems(problems)
        return 1

    if args.sources:
        with open(args.sources, "w", encoding="utf-8") as out:
            out.writelines(f"{target}\t{test}\n" for target, test in discovered)

    if args.group:
        if args.group not in GROUPS:
            valid = ", ".join(GROUPS)
            print(
                f"unknown harness group {args.group!r}; expected one of: {valid}",
                file=sys.stderr,
            )
            return 1
        allowed = set(GROUPS[args.group])
        pool = [
            (target, test)
            for target, test in discovered
            if f"{target}::{test}" in allowed
        ]
    else:
        pool = list(discovered)

    filters = args.filters
    found = [
        (target, test)
        for target, test in pool
        if not filters or any(f in (f"{target}::{test}", target) for f in filters)
    ]

    longest_first = sorted(
        sorted(found), key=lambda pair: takes(f"{pair[0]}::{pair[1]}"), reverse=True
    )
    for target, test in longest_first:
        print(target, test, sep="\t")
    return 0


def main():
    parser = argparse.ArgumentParser(
        description="Validate and select tern-server's differential harness groups."
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--check",
        action="store_true",
        help="Validate group coverage, TAKES entries, and ci.yml matrix (default).",
    )
    mode.add_argument(
        "--list-groups",
        action="store_true",
        help="List all named harness groups with counts and estimated durations.",
    )
    mode.add_argument(
        "--select",
        action="store_true",
        help="Print `<target>\\t<test>` lines sorted longest-first for scripts/run-harnesses.sh.",
    )
    parser.add_argument(
        "--group",
        default="",
        help="Named harness group to select (for --select).",
    )
    parser.add_argument(
        "--sources",
        default="",
        help="Write all discovered `<target>\\t<test>` pairs to this file (for --select).",
    )
    parser.add_argument(
        "--tests-dir",
        type=pathlib.Path,
        default=TESTS_DIR,
        help=argparse.SUPPRESS,
    )
    parser.add_argument(
        "--workflow",
        type=pathlib.Path,
        default=WORKFLOW,
        help=argparse.SUPPRESS,
    )
    parser.add_argument(
        "--no-workflow",
        action="store_true",
        help=argparse.SUPPRESS,
    )
    parser.add_argument(
        "filters",
        nargs="*",
        help="Optional target or target::test filters (for --select).",
    )
    args = parser.parse_args()

    if args.list_groups:
        return cmd_list_groups(args)
    if args.select:
        return cmd_select(args)
    return cmd_check(args)


if __name__ == "__main__":
    sys.exit(main())
