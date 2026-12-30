"""What the benchmark history of `main` holds, and what a new result changes in it.

scripts/benchmark_history.py keeps it in a ref and says what to measure next.
docs/performance.md ("The history of main") has the rules in words. Each system is a history
of its own, and nothing here compares two of them.

The words used here:

- A leg is one part of the benchmarks on one system, as a job of ci-benchmarks.yml runs it,
  and a point is what came of it: its numbers, or why there are none. The numbers of a day's
  point are of `main`, beside those of the accepted release on the same runner.
- A series is the points of a workload that can be compared: same toolchain, runner and work.
- The level of a count is the last value nothing speaks against, with its commit. Only a day
  that is not above it, or a rise that was confirmed, moves it.
- A check is a comparison still to be made of the commit of a level with a later one that
  counted more. A rise is one such comparison that confirmed it.
"""

import collections
import json

import benchmark_report

FORMAT = 1
STATE = "state.json"

SYSTEMS = ("macOS", "Linux", "Windows")
# The jobs of ci-benchmarks.yml. All counts are in the first.
COMPARE, DESKTOP = PARTS = ("compare", "desktop")

# What came of a leg. One that GitHub had no runner for was missed, and so was one of which
# GitHub does not say what happened. Only those are measured again for the same commit.
MEASURED, MISSED, FAILED = "measured", "missed", "failed"
# What a leg was for: the day's result, or a check.
DAY, CHECK = "day", "check"

# On how many measured days in a row a time has to be slower than in the accepted release
# before it is marked.
MARKED_AFTER = 3

COUNTS = benchmark_report.COUNTS
UNITS = {**benchmark_report.COUNTS, **benchmark_report.OTHERS}
# What a time or the memory of a process is called when it is worse.
WORSE = ("slower", "more")
NOT_COMPARED = "not compared"
# What scripts/benchmark_report.py says when a job ended before it measured both twice.
ONE_RUN = "needs a second run"
FIRST = "it is its first result"
ROSE = "**confirmed to have risen**"
BACK = "it is back where it was"

# One number of a point, kept as a list in this order: `main`'s, the accepted release's or
# None, how far apart samples of one build are, on the side where they are most, what the
# comparison calls it, the table it is in, a digest of what makes the workload the same work,
# and how far apart `main`'s own samples are, which is what its days are held against.
Number = collections.namedtuple("Number", "value reference noise assessment table work own")

# What is to be said of a result: a sentence, or what holds for the workload of this name.
Note = collections.namedtuple("Note", "what name", defaults=(None,))


class Unreadable(Exception):
    """Why what the ref holds cannot be used."""


def new_state():
    return {"format": FORMAT, "baselines": [], "systems": {}, "rises": [], "issues": []}


def numbers(point):
    return {name: Number(*kept) for name, kept in point["numbers"].items()}


def short(commit):
    return commit[:9]


class History:
    """The history as `read` finds it: a function that takes a path and returns its text, or
    None. Nothing is written here: `changed` says which files are different now."""

    def __init__(self, read):
        self.read = read
        self.before = read(STATE)
        self.months = {}
        try:
            self.state = json.loads(self.before) if self.before else new_state()
            found = self.state["format"]
        except (ValueError, TypeError, KeyError) as error:
            raise Unreadable(f"{STATE} is not what this script wrote: {error!r}") from None
        if found != FORMAT:
            raise Unreadable(f"{STATE} has the format {found!r}, and this script reads {FORMAT}")

    def changed(self):
        """The files that are no longer what they were, by path."""
        files = {
            path: "".join(json.dumps(points[key], sort_keys=True) + "\n" for key in sorted(points))
            for path, points in self.months.items()
            if points
        }
        files[STATE] = json.dumps(self.state, indent=1, sort_keys=True) + "\n"
        return {path: text for path, text in files.items() if text != self.read(path)}

    # --- What it holds ------------------------------------------------------

    @property
    def baseline(self):
        """The accepted release every day is compared with, or None in a new history."""
        return self.state["baselines"][-1] if self.state["baselines"] else None

    def system(self, name):
        empty = {"parts": {}, "workloads": {}, "checks": []}
        return self.state["systems"].setdefault(name, empty)

    def month(self, system, month):
        """The points of a month, such as 2027-01, by what tells them apart."""
        path = f"{system}/{month}.jsonl"
        if path not in self.months:
            lines = (self.read(path) or "").splitlines()
            self.months[path] = {identity(point): point for point in map(json.loads, lines)}
        return self.months[path]

    def recent(self, system, part, months=3):
        """The points of the days of its last months, the oldest first."""
        last = self.system(system)["parts"].get(part)
        if last is None:
            return []
        year, month = map(int, last["day"].split("-")[:2])
        found = []
        for back in range(months):
            years, index = divmod(year * 12 + month - 1 - back, 12)
            found += self.month(system, f"{years:04}-{index + 1:02}").values()
        wanted = [p for p in found if p["part"] == part and p["purpose"] == DAY]
        return sorted(wanted, key=lambda p: (p["day"], p["position"], int(p["run"])))

    def newest(self, system, part):
        """The last point of the part that has numbers, or None."""
        measured = [p for p in self.recent(system, part) if p["outcome"] == MEASURED]
        return measured[-1] if measured else None

    # --- What changes it ----------------------------------------------------

    def accept(self, baseline):
        """Compares every day from now on with another release. A run that is started again
        accepts nothing twice, nor in place of what a later one accepted."""
        if self.baseline is None or int(baseline["run"]) > int(self.baseline["run"]):
            self.state["baselines"].append(baseline)

    def add(self, system, part, point):
        """Takes in the point of a day or of a check, and returns what is to be said of it."""
        if point["purpose"] == CHECK:
            return self.add_check(system, point)
        parts = self.system(system)["parts"]
        last = parts.get(part)
        ahead = point["position"] - last["position"] if last else 1
        known = last and (last["outcome"], last["reference"]) == (MEASURED, point["reference"])
        if ahead < 0 or (ahead == 0 and known):
            return [Note(f"{short(point['commit'])} is in the history already, or older than it")]
        again = last and (last["day"], last["commit"]) == (point["day"], point["commit"])
        runs = {*(last["runs"] if again else ()), point["run"]}
        parts[part] = {
            **{field: point[field] for field in ("day", "commit", "position", "reference")},
            **{field: point[field] for field in ("outcome", "why")},
            "runs": sorted(runs),
        }
        self.keep(system, point)
        if point["outcome"] != MEASURED:
            return [Note(f"{short(point['commit'])} has no result: {point['why']}")]
        said = [Note(f"{short(point['commit'])} measured, {len(point['numbers'])} numbers")]
        said += [Note("without a number", name) for name in sorted(point["missing"])]
        for name, number in numbers(point).items():
            said += self.follow(system, name, number, point)
        self.drop_gone(system, point)
        return said

    def keep(self, system, point):
        self.month(system, point["day"][:7])[identity(point)] = point

    def follow(self, system, name, number, point):
        """Puts one number of a day into its series."""
        workloads = self.system(system)["workloads"]
        series = {"toolchain": point["toolchain"], "runner": point["runner"], "work": number.work}
        old = workloads.get(name)
        why = new_series(old, series)
        if why:
            since = {"day": point["day"], "commit": point["commit"], "why": why}
            workloads[name] = {**series, "since": since, "part": point["part"]}
        track = workloads[name]
        track["table"] = number.table
        if number.table not in COUNTS:
            follow_time(track, number, point)
            return []
        if old and (old["toolchain"], old["work"]) == (track["toolchain"], track["work"]):
            # On another runner the level still stands, until the two commits were compared
            # there.
            track["level"] = old["level"]
        else:
            if old:
                self.give_up(system, name, point, f"its series ended, since {why}")
            track["level"] = level(number, point)
        return self.judge(system, name, number, point)

    def judge(self, system, name, number, point):
        """Moves the level of a count to this one, or has it checked when it is above it or
        when the level is from another runner."""
        track = self.system(system)["workloads"][name]
        good = track["level"]
        if good["commit"] == point["commit"]:
            # It was measured beside another release too, and nothing rises within a commit.
            if good["runner"] != point["runner"]:
                track["level"] = level(number, point)
            return []
        noise = max(number.own, good["noise"])
        rose = number.value - good["value"] > noise
        if rose or good["runner"] != point["runner"]:
            return self.suspect(system, name, good, point) if self.unchecked(system, name) else []
        said = []
        if not self.unchecked(system, name):
            self.forget_check(system, name)
            said.append(Note("back at its level before a rise was confirmed", name))
        track["level"] = level(number, point)
        for rise in self.open_rises(system, name):
            if number.value <= rise["before"] + noise:
                rise["over"] = {"day": point["day"], "commit": point["commit"], "why": BACK}
                said.append(Note(f"back where it was before {short(rise['to'])}", name))
        return said

    def unchecked(self, system, name):
        return all(name not in check["names"] for check in self.system(system)["checks"])

    def open_rises(self, system, name):
        about = (system, name)
        return [
            rise
            for rise in self.state["rises"]
            if (rise["system"], rise["name"]) == about and not rise["over"]
        ]

    def suspect(self, system, name, good, point):
        """Asks for the commit of the level and this one to be compared on one runner."""
        check = {
            "from": good["commit"],
            "from_position": good["position"],
            "to": point["commit"],
            "to_position": point["position"],
        }
        checks = self.system(system)["checks"]
        found = next((known for known in checks if check.items() <= known.items()), None)
        if found is None:
            found = {**check, "day": point["day"], "names": []}
            checks.append(found)
        found["names"] = sorted({*found["names"], name})
        why = "above its level" if good["runner"] == point["runner"] else "on another runner"
        return [Note(f"{why}, so to be measured once more against {short(good['commit'])}", name)]

    def forget_check(self, system, name):
        kept = self.system(system)
        for check in kept["checks"]:
            check["names"] = [other for other in check["names"] if other != name]
        kept["checks"] = [check for check in kept["checks"] if check["names"]]

    def give_up(self, system, name, point, why):
        """Ends what is open about a count that can no longer be compared with what it was."""
        self.forget_check(system, name)
        for rise in self.open_rises(system, name):
            rise["over"] = {"day": point["day"], "commit": point["commit"], "why": why}

    def drop_gone(self, system, point):
        """Forgets the workloads of the part that no longer exist. One that has no number this
        time is still there."""
        workloads = self.system(system)["workloads"]
        for name in list(workloads):
            known = (name, name.split(" ")[0])
            if (
                workloads[name]["part"] == point["part"]
                and name not in point["numbers"]
                and not any(about in point["missing"] for about in known)
            ):
                self.give_up(system, name, point, "it is no longer measured")
                del workloads[name]

    def add_check(self, system, point):
        """Settles the check the two builds were compared for."""
        kept = self.system(system)
        between = (point["reference"], point["commit"])
        check = next((c for c in kept["checks"] if (c["from"], c["to"]) == between), None)
        said = f"{short(between[0])} against {short(between[1])}"
        if check is None:
            return [Note(f"{said} was no longer to be checked")]
        if point["outcome"] == MISSED:
            return [Note(f"{said} is still to be checked: {point['why']}")]
        kept["checks"].remove(check)
        found = numbers(point) if point["outcome"] == MEASURED else {}
        about = {name: point["numbers"][name] for name in check["names"] if name in found}
        self.keep(system, {**point, "numbers": about})
        if not found:
            # The level stays, so the next day that is above it asks again.
            return [Note(f"{said} could not be checked: {point['why']}")]
        lines, settled = [], []
        for name in check["names"]:
            number = found.get(name)
            if number is None or number.reference is None or number.assessment == ONE_RUN:
                lines.append(Note(f"without a number when {said} was measured again", name))
                continue
            settled.append(name)
            if number.assessment == "more":
                self.confirm(system, name, number, check, point)
                lines.append(Note(ROSE, f"{name} ({said_change(number)})"))
            else:
                self.stand(system, name, number, point)
                lines.append(Note(f"no higher when {said} was measured again", name))
        newest = self.newest(system, COMPARE)
        if newest and newest["position"] > check["to_position"]:
            # Days that came meanwhile were not held against a level that was in doubt.
            for name, number in numbers(newest).items():
                if name in settled:
                    lines += self.judge(system, name, number, newest)
        return lines

    def confirm(self, system, name, number, check, point):
        places = ("from", "from_position", "to", "to_position")
        self.state["rises"].append(
            {
                "system": system,
                "name": name,
                "table": number.table,
                "before": number.reference,
                "after": number.value,
                **{field: check[field] for field in places},
                "day": point["day"],
                "run": point["run"],
                "issue": None,
                "over": None,
            }
        )
        # The next rise is one above this. The accepted release still shows both.
        self.system(system)["workloads"][name]["level"] = level(number, point)

    def stand(self, system, name, number, point):
        """Keeps the commit of the level, with what it counted when it was measured again: the
        runner may count otherwise by now, and the first number may have been the odd one."""
        good = self.system(system)["workloads"][name]["level"]
        good.update(value=number.reference, runner=point["runner"])
        for rise in self.state["rises"]:
            # The odd one had passed for its end.
            if (rise["system"], rise["name"]) == (system, name) and rise["over"]:
                if rise["over"]["why"] == BACK and good["value"] > rise["before"] + good["noise"]:
                    rise["over"] = None


def said_change(number):
    amount = benchmark_report.benchmark.amount
    unit = UNITS[number.table]
    return f"{amount(number.reference, unit)} to {amount(number.value, unit)}"


def identity(point):
    """What tells a point from the others of its system. A leg that is measured again on the
    same day, because GitHub had no runner for it, replaces what it had."""
    fields = ("day", "part", "purpose", "commit", "reference")
    return " ".join(point[field] for field in fields)


def level(number, point):
    return {
        "value": number.value,
        "noise": number.own,
        "commit": point["commit"],
        "position": point["position"],
        "runner": point["runner"],
    }


def new_series(old, series):
    """Why the number starts a series, or None when it goes on with the one there is."""
    if old is None:
        return FIRST
    for field, what in (("toolchain", "the toolchain"), ("runner", "the runner")):
        if old[field] != series[field]:
            return f"{what} went from {old[field]} to {series[field]}"
    return "the workload changed" if old["work"] != series["work"] else None


def follow_time(track, number, point):
    """Counts the measured days in a row on which it was worse than in the accepted release,
    each time measured on one runner."""
    higher = track.get("higher")
    if number.assessment not in WORSE:
        track["higher"] = None
    elif higher and higher["reference"] == point["reference"]:
        higher["days"] += 1
    else:
        track["higher"] = {
            "days": 1,
            "day": point["day"],
            "commit": point["commit"],
            "reference": point["reference"],
        }


def marked(track):
    higher = track.get("higher")
    return bool(higher) and higher["days"] >= MARKED_AFTER
