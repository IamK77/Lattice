"""Reject unrecorded, stale, or expired advisory exceptions; warn before expiry."""
from datetime import date, datetime, timezone
import json
import os
from pathlib import Path
import sys
import tomllib

WARNING_DAYS = 30


def errors(config, exceptions, packages, today):
    ignored = [item["id"] if isinstance(item, dict) else item for item in config.get("advisories", {}).get("ignore", [])]
    recorded = [item["id"] for item in exceptions]
    problems = []
    if len(set(ignored)) != len(ignored) or len(set(recorded)) != len(recorded) or set(ignored) != set(recorded):
        problems.append("Every ignored advisory must have exactly one matching exception record.")
    locked = {(item["name"], item["version"]) for item in packages}
    for item in exceptions:
        if not item.get("owner") or not item.get("reason"):
            problems.append(f"{item['id']}: owner and reason are required.")
        if (item.get("package"), item.get("version")) not in locked:
            problems.append(f"{item['id']}: dependency changed; review or remove the exception.")
        try:
            expires = date.fromisoformat(item["expires"])
        except (KeyError, ValueError):
            problems.append(f"{item['id']}: invalid expiry date.")
            continue
        if today >= expires:
            problems.append(f"{item['id']}: exception expired on {expires}; review is required.")
    return problems


def warnings(exceptions, today, days=WARNING_DAYS):
    """Return notices for exceptions that expire within `days` days but have not expired."""
    notices = []
    for item in exceptions:
        try:
            expires = date.fromisoformat(item["expires"])
        except (KeyError, ValueError):
            continue
        remaining = (expires - today).days
        if 0 < remaining <= days:
            notices.append(f"{item['id']}: exception expires on {expires} ({remaining} day{'' if remaining == 1 else 's'} left); review it before then.")
    return notices


def report(problems, notices, annotate, out=None, err=None):
    """Print notices as warnings (GitHub annotations when `annotate`) and problems as errors."""
    out = out or sys.stdout
    err = err or sys.stderr
    for notice in notices:
        print(f"::warning title=Advisory exception expiring::{notice}" if annotate else f"warning: {notice}", file=out)
    for problem in problems:
        print(problem, file=err)
    if not problems:
        print("Advisory exceptions are recorded, current, and unexpired.", file=out)
    return bool(problems)


def main():
    root = Path(__file__).resolve().parent.parent
    config = tomllib.loads((root / "deny.toml").read_text())
    exceptions = json.loads((root / "advisory-exceptions.json").read_text())
    packages = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    today = datetime.now(timezone.utc).date()
    problems = errors(config, exceptions, packages, today)
    return report(problems, warnings(exceptions, today), os.environ.get("GITHUB_ACTIONS") == "true")


if __name__ == "__main__":
    sys.exit(main())
