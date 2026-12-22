"""Pure release planning and narrowly scoped manifest/changelog updates."""
from dataclasses import dataclass
import re
import tomllib

from conventional import parse


@dataclass(frozen=True, order=True)
class Version:
    major: int
    minor: int
    patch: int

    @classmethod
    def read(cls, value):
        if not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", value):
            raise ValueError("Automatic publication supports stable X.Y.Z versions only.")
        return cls(*(int(part) for part in value.split(".")))

    def __str__(self):
        return f"{self.major}.{self.minor}.{self.patch}"


def propose(current, published, messages):
    current = Version.read(current)
    if published is None:
        return str(current)
    previous = Version.read(published)
    if current < previous:
        raise ValueError("Cargo version is behind the latest published release; synchronize main first.")
    if current > previous:
        return str(current)
    commits = [parse(message) for message in messages]
    if any(commit is None for commit in commits):
        raise ValueError("Release changes must have Conventional Commit subjects.")
    if any(commit.breaking for commit in commits):
        return str(Version(previous.major + 1, 0, 0) if previous.major else Version(0, previous.minor + 1, 0))
    if any(commit.kind == "feat" for commit in commits):
        return str(Version(previous.major, previous.minor + 1, 0))
    if any(commit.kind in {"fix", "perf", "revert"} for commit in commits):
        return str(Version(previous.major, previous.minor, previous.patch + 1))
    return None


def _version_assignment(text, old, new):
    pattern = r'(?m)^(version\s*=\s*)"' + re.escape(old) + r'"(\s*(?:#.*)?)$'
    result, count = re.subn(pattern, lambda match: f'{match[1]}"{new}"{match[2]}', text)
    if count != 1:
        raise ValueError("Expected exactly one package version assignment.")
    return result


def release_version(manifest):
    """The one version every crate of the workspace inherits."""
    if manifest["package"]["version"] != {"workspace": True}:
        raise ValueError("The release package must inherit the workspace version.")
    return manifest["workspace"]["package"]["version"]


def cargo_manifest(text, new):
    before = tomllib.loads(text)
    old = release_version(before)
    sections = re.split(r"(?m)(?=^\[)", text)
    indexes = [i for i, section in enumerate(sections) if section.startswith(("[workspace.package]\n", "[workspace.package]\r\n"))]
    if len(indexes) != 1:
        raise ValueError("Expected one standalone Cargo workspace.package section.")
    index = indexes[0]
    sections[index] = _version_assignment(sections[index], old, new)
    result = "".join(sections)
    before["workspace"]["package"]["version"] = new
    if tomllib.loads(result) != before:
        raise ValueError("Release update changed unrelated Cargo metadata.")
    return result


def cargo_lock(text, names, new):
    before = tomllib.loads(text)
    packages = [item for item in before["package"] if "source" not in item]
    if sorted(item["name"] for item in packages) != sorted(names):
        raise ValueError("Cargo.lock must hold exactly the local release packages.")
    if len({item["version"] for item in packages}) != 1:
        raise ValueError("Local release packages must share one version.")
    old = packages[0]["version"]
    chunks = re.split(r"(?m)(^\[\[package\]\]\r?\n)", text)
    matched = 0
    for index in range(2, len(chunks), 2):
        item = tomllib.loads(chunks[index])
        if "source" not in item:
            chunks[index] = _version_assignment(chunks[index], old, new)
            matched += 1
    if matched != len(packages):
        raise ValueError("Unsupported Cargo.lock layout.")
    result = "".join(chunks)
    for item in packages:
        item["version"] = new
    if tomllib.loads(result) != before:
        raise ValueError("Release update changed unrelated locked dependencies.")
    return result


def split_changelog(text):
    marker = "## [Unreleased]"
    if text.count(marker) != 1:
        raise ValueError("Changelog needs one Unreleased section and no duplicate release.")
    introduction, remainder = text.split(marker)
    following = re.search(r"(?m)^## \[", remainder)
    body = remainder[:following.start()] if following else remainder
    history = remainder[following.start():] if following else ""
    return introduction + marker, body, history


def curated(body):
    """Whether someone wrote notes; headings, rules and comments alone are none."""
    body = re.sub(r"(?s)<!--.*?-->", "", body)
    return any(re.search(r"\w", line) and not re.match(r"\s*#{1,6}\s", line) for line in body.splitlines())


def noteworthy(commits):
    """The commits that users may notice, each with its section in the changelog."""
    for commit in commits:
        parsed = parse(commit["message"])
        if parsed is None:
            raise ValueError("Invalid release commit subject.")
        category = "Breaking changes" if parsed.breaking else {
            "feat": "Added", "fix": "Fixed", "perf": "Performance", "revert": "Fixed",
        }.get(parsed.kind)
        if category is not None:
            yield commit, parsed, category


def left_out(text, commits):
    """Subjects that curated notes replace, for a reviewer to check against them."""
    commits = list(noteworthy(commits))
    if not curated(split_changelog(text)[1]):
        return []
    return [(commit["message"].splitlines()[0], commit["sha"][:12], parsed.breaking)
            for commit, parsed, _ in commits]


def changelog(text, version, commits):
    if re.search(r"(?m)^## \[" + re.escape(version) + r"\]", text):
        raise ValueError("Changelog needs one Unreleased section and no duplicate release.")
    introduction, body, history = split_changelog(text)
    additions = {}
    # Notes written for users stand alone. Commit subjects only fill an empty section.
    commits = list(noteworthy(commits))
    for commit, parsed, category in [] if curated(body) else commits:
        # Notes are reviewed in a PR; no commit text is executed as a command.
        description = re.sub(r"([\\`*\[\]<>])", r"\\\1", parsed.description)
        scope = f"{parsed.scope}: " if parsed.scope else ""
        additions.setdefault(category, []).append(f"- {scope}{description} ({commit['sha'][:12]}).")
    for category, entries in additions.items():
        heading = f"### {category}"
        match = re.search(r"(?m)^" + re.escape(heading) + r"\s*$", body)
        if match:
            next_heading = re.search(r"(?m)^### ", body[match.end():])
            end = match.end() + next_heading.start() if next_heading else len(body)
            body = body[:end].rstrip() + "\n" + "\n".join(entries) + "\n\n" + body[end:]
        else:
            body = body.rstrip() + f"\n\n{heading}\n\n" + "\n".join(entries) + "\n"
    if not body.strip():
        raise ValueError("A release needs reviewable change notes.")
    return introduction + f"\n\n## [{version}]\n\n" + body.strip() + "\n\n" + history


def local_packages(manifest):
    dependencies = manifest.get("dependencies", {})
    return {manifest["package"]["name"]} | {
        name for name, value in dependencies.items() if isinstance(value, dict) and "path" in value}


def prepare_files(files, version, commits):
    Version.read(version)
    manifest = tomllib.loads(files["Cargo.toml"])
    if manifest["package"].get("publish") is not False:
        raise ValueError("Registry publication is outside this release workflow.")
    return {
        "Cargo.toml": cargo_manifest(files["Cargo.toml"], version),
        "Cargo.lock": cargo_lock(files["Cargo.lock"], local_packages(manifest), version),
        "CHANGELOG.md": changelog(files["CHANGELOG.md"], version, commits),
    }
