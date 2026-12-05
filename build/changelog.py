#!/usr/bin/env python3
"""CHANGELOG.md for CI: print a release's lines, or record the openGym version a release runs.

  changelog.py section <version>           the "- " lines of "## <version>" (exit 1 if missing or empty)
  changelog.py runs <version> <app> <x.y.z>  make sure "## <version>" exists and says "runs <app> <x.y.z>"
                                            (app: openGym or openNutrition)
  changelog.py opengym <version> <x.y.z>   the same for openGym (older name)
  changelog.py test                        self-checks
"""
import re
import sys
from pathlib import Path

FILE = Path(__file__).resolve().parent.parent / "CHANGELOG.md"


def block(lines, version):
    """(start, end) of the lines under "## <version>", or None."""
    heads = [i for i, l in enumerate(lines) if l.rstrip() == f"## {version}"]
    if not heads:
        return None
    start = heads[0] + 1
    end = next((i for i in range(start, len(lines)) if lines[i].startswith("## ")), len(lines))
    return start, end


def section(text, version):
    lines = text.splitlines()
    b = block(lines, version)
    found = [l.rstrip() for l in lines[b[0]:b[1]] if l.startswith("- ")] if b else []
    return found or None


def opengym(text, version, og):
    return runs(text, version, "openGym", og)


def runs(text, version, app, v):
    want = f"- New: runs {app} {v}."
    line = re.compile(rf"^- New: runs {re.escape(app)} [0-9][0-9.]*\.$")
    lines = text.splitlines()
    b = block(lines, version)
    if b is None:
        top = next((i for i, l in enumerate(lines) if l.startswith("## ")), len(lines))
        lines[top:top] = [f"## {version}", want, ""]
    else:
        old = [i for i in range(*b) if line.match(lines[i])]
        if old:
            lines[old[0]] = want
        else:
            items = [i for i in range(*b) if lines[i].startswith("- ")]
            at = items[-1] + 1 if items else b[0]
            lines.insert(at, want)
    return "\n".join(lines) + "\n"


def test():
    log = "# Changelog\n\nIntro.\n\n## 2.0.1\n- New: a\n- Fixed: b\n\n## 1.4.6 (build 26)\n- Better: c\n"
    assert section(log, "2.0.1") == ["- New: a", "- Fixed: b"]
    assert section(log, "2.0.10") is None
    assert section(log, "1.4.6") is None
    assert section("# Changelog\n\n## 2.0.1\n\n## 2.0.0\n- New: x\n", "2.0.1") is None, "empty section"
    assert section("## 2.0.2 \n- New: x\n", "2.0.2") == ["- New: x"], "trailing space, as the app reads it"

    added = opengym(log, "2.0.2", "1.4.7")
    assert added.startswith("# Changelog\n\nIntro.\n\n## 2.0.2\n- New: runs openGym 1.4.7.\n\n## 2.0.1\n"), added
    assert section(added, "2.0.1") == ["- New: a", "- Fixed: b"]

    again = opengym(added, "2.0.2", "1.4.8")
    assert section(again, "2.0.2") == ["- New: runs openGym 1.4.8."], again
    assert opengym(again, "2.0.2", "1.4.8") == again, "already there: unchanged"

    mine = "# Changelog\n\n## 2.0.2\n- Fixed: d\n- New: runs openGym 1.4.7.\n"
    assert section(opengym(mine, "2.0.2", "1.4.8"), "2.0.2") == ["- Fixed: d", "- New: runs openGym 1.4.8."]
    assert section(opengym("# Changelog\n\n## 2.0.2\n- Fixed: d\n", "2.0.2", "1.4.8"), "2.0.2") == ["- Fixed: d", "- New: runs openGym 1.4.8."]
    both = runs(runs(log, "3.0.1", "openGym", "1.4.7"), "3.0.1", "openNutrition", "0.3.1")
    assert section(both, "3.0.1") == ["- New: runs openGym 1.4.7.", "- New: runs openNutrition 0.3.1."], both
    newer = runs(both, "3.0.1", "openNutrition", "0.3.2")
    assert section(newer, "3.0.1") == ["- New: runs openGym 1.4.7.", "- New: runs openNutrition 0.3.2."], "replaced, openGym's kept"
    print("ok")


def main(args):
    if args == ["test"]:
        return test()
    if len(args) == 2 and args[0] == "section":
        lines = section(FILE.read_text(encoding="utf-8"), args[1])
        if not lines:
            sys.exit(f"CHANGELOG.md has no lines for {args[1]}.")
        print("\n".join(lines))
        return
    if len(args) == 3 and args[0] == "opengym":
        args = ["runs", args[1], "openGym", args[2]]
    if len(args) == 4 and args[0] == "runs" and args[2] in ("openGym", "openNutrition"):
        FILE.write_text(runs(FILE.read_text(encoding="utf-8"), args[1], args[2], args[3]), encoding="utf-8")
        return
    sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
