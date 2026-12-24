"""Run a command in a synthetic home and fail if it reads or changes Lattice's files.

    python3 scripts/check_test_home.py cargo test --workspace

`~/.lattice` holds private conversations and sometimes keys, so no test may
look there. A test that does passes on a machine without the directory, which
is every CI runner. This gives the command a home that has one, filled with
synthetic files, and compares access and modification times afterwards.

Only the locations in FILES are watched: add new ones there. Asking whether a
file exists leaves no trace, so it is not noticed.
"""

import os
from pathlib import Path
import subprocess
import sys
import tempfile


# The files the product keeps under HOME by default, with harmless content.
FILES = {
    "ledgers/20260701-090000-tui.jsonl": "{}\n",
    "tui/20260701-090000.jsonl": "{}\n",
    "chat/20260701-090000.jsonl": "{}\n",
    "experts/synthetic.jsonl": "{}\n",
    "streams/synthetic.jsonl": "{}\n",
    "models.json": '{"models": {}}\n',
    "preferences.json": "{}\n",
    "assembly.json": '{"overlay": 1}\n',
    "trust.json": '{"grants": []}\n',
    "mcp.json": '{"mcpServers": {}}\n',
    "mcp.lock.json": '{"servers": {}}\n',
    "prompts/900-synthetic.md": "A synthetic section.\n",
    "expert-definitions/synthetic.json": "{}\n",
    "expert-activations/synthetic.json": "{}\n",
    "components/synthetic/component.json": "{}\n",
    "workshop/synthetic/component.json": "{}\n",
    "setup-tests/synthetic.jsonl": "{}\n",
    "drivers/desktop": "synthetic\n",
}
# Last read before the last change: Linux with `relatime` and macOS both skip
# recording a read otherwise.
READ_AT = 946684800 * 10**9
CHANGED_AT = READ_AT + 10**9


def create(root, files):
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    paths = [root, *sorted(root.rglob("*"))]
    for path in paths:
        os.utime(path, ns=(READ_AT, CHANGED_AT))
    return paths


def touched(paths):
    """What happened to each path. Stat everything first: listing is a read."""
    found = {}
    for path in paths:
        try:
            status = path.lstat()
        except FileNotFoundError:
            found[path] = "removed"
            continue
        if status.st_mtime_ns != CHANGED_AT:
            found[path] = "changed"
        elif status.st_atime_ns != READ_AT:
            found[path] = "read"
    return found


def detects_reads(scratch):
    """Whether this filesystem records reads. Some are mounted `noatime`."""
    probe = scratch / "probe"
    paths = create(probe, {"file": "probe\n"})
    (probe / "file").read_text(encoding="utf-8")
    list(probe.iterdir())
    return touched(paths) == {path: "read" for path in paths}


def run(command, scratch):
    if not detects_reads(scratch):
        print(f"Cannot check: {scratch} does not record when a file is read.", file=sys.stderr)
        return 2
    home = scratch / "home"
    paths = create(home / ".lattice", FILES)
    environment = dict(os.environ, HOME=str(home))
    # Toolchains and downloaded crates stay where they are.
    for name, directory in (("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")):
        environment.setdefault(name, str(Path.home() / directory))
    status = subprocess.run(command, env=environment).returncode
    found = touched(paths)
    for path, what in found.items():
        print(f"~/{path.relative_to(home)} was {what}", file=sys.stderr)
    if found:
        print(
            "A test reached the default ~/.lattice. Pass it a temporary path, or run it\n"
            "with `ran_in_own_home` from tests/common/own_home.rs.",
            file=sys.stderr,
        )
    return status or bool(found)


def main(arguments):
    if not arguments:
        print("usage: check_test_home.py <command> [argument ...]", file=sys.stderr)
        return 2
    with tempfile.TemporaryDirectory() as directory:
        return int(run(arguments, Path(directory)))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
