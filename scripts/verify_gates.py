"""Run Typeditor's locked engineering gates and optionally write a JSON report."""

from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import asdict, dataclass, field
import hashlib
import html
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from time import monotonic
from typing import Callable
from urllib.parse import unquote, urlsplit


ROOT = Path(__file__).resolve().parents[1]
CHARTER_LIMIT = 20_000
TAIL_LIMIT = 8_192
HEADLESS = {
    "typeditor-core": (),
    "typeditor-preview": ("--features", "layout"),
    "typeditor-theme": (),
    "typeditor-app": ("--features", "shell"),
}
GPUI_FREE = {
    "typeditor-process": (),
    "typeditor-core": ("--all-features",),
    "typeditor-export": ("--all-features",),
    "typeditor-ai": ("--all-features",),
    "typeditor-theme": ("--no-default-features",),
    "typeditor-preview": ("--no-default-features", "--features", "layout"),
}
# Expected inventories in core/src/lsp/tests.rs, editor/src/view/ide/tests/live.rs,
# and app/src/shell/lsp/{mod,console}.rs. An exact count catches missing coverage.
LIVE_TESTS = {
    "typeditor-core": (("lsp::tests::live_", "--ignored", 3),),
    "typeditor-editor": (("view::ide::tests::live::", "--include-ignored", 3),),
    "typeditor-app": (
        ("live_rename_rejects_disk_change_after_decode", "--include-ignored", 1),
        ("real_tinymist_reports_ready_and_reaps_process", "--include-ignored", 1),
    ),
}
GPUI_PACKAGE = re.compile(r"^[\s│├└─|+\x60\\-]*(gpui(?:[-_][\w-]+)?) v\S+", re.MULTILINE)
TEST_RESULT = re.compile(
    r"^test result: .*? (\d+) passed; (\d+) failed; (\d+) ignored;", re.MULTILINE
)
FENCE = re.compile(r"^ {0,3}(" + r"\x60{3,}|~{3,})(.*)$")
ATX_HEADING = re.compile(r"^ {0,3}#{1,6}\s+(.+?)\s*#*\s*$")
SETEXT_HEADING = re.compile(r"^ {0,3}(?:=+|-+)\s*$")
HTML_ANCHOR = re.compile(r"""<(?:a|[a-z]\w*)\b[^>]*?\s(?:id|name)=["']([^"']+)["']""")
LINK_START = re.compile(r"(?<!\\)\]\(\s*|^ {0,3}\[[^\]\n]+\]:[ \t]*", re.MULTILINE)
MARKDOWN_ESCAPE = re.compile(r"\\([!\"#$%&'()*+,\-./:;<=>?@\[\]\\^_\x60{|}~])")
INLINE_CODE = re.compile(r"(?<!\x60)(\x60+)(?!\x60)(.*?)\1(?!\x60)")


class GateError(Exception):
    """A failed check with a user-facing explanation."""


def check_charter(path: Path) -> int:
    size = path.stat().st_size
    if size > CHARTER_LIMIT:
        raise GateError(f"{path.name} is {size:,} bytes (limit {CHARTER_LIMIT:,})")
    return size


def verify_manifest(path: Path, head: str) -> int:
    manifest = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or manifest.get("git_head") != head:
        raise GateError(f"manifest git_head does not match {head}")

    def verify_file(name: str, expected: object, file: Path) -> None:
        if not isinstance(expected, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", expected):
            raise GateError(f"invalid SHA-256 for {name}")
        digest = hashlib.sha256()
        with file.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(block)
        if digest.hexdigest() != expected.lower():
            raise GateError(f"SHA-256 mismatch for {name} ({file})")

    for key in ("binary", "tinymist"):
        name = manifest.get(f"{key}_path")
        if not isinstance(name, str) or not name:
            raise GateError(f"missing {key}_path")
        verify_file(key, manifest.get(f"{key}_sha256"), path.parent / name)

    shots = manifest.get("shots")
    if not isinstance(shots, list) or not shots:
        raise GateError("manifest must contain at least one shot")
    for shot in shots:
        name = shot.get("file") if isinstance(shot, dict) else None
        if not isinstance(name, str):
            raise GateError("shot has no file")
        relative = Path(name)
        image = (path.parent / relative).resolve()
        if (relative.is_absolute() or relative.suffix.lower() != ".png"
                or not image.is_relative_to(path.parent.resolve())):
            raise GateError(f"shot must be a relative PNG in the manifest directory ({name})")
        with image.open("rb") as stream:
            if stream.read(8) != b"\x89PNG\r\n\x1a\n" or not stream.read(1):
                raise GateError(f"invalid PNG signature or missing PNG data ({name})")
        verify_file(name, shot.get("sha256"), image)
    return len(shots)


def gpui_matches(tree: str) -> list[str]:
    return GPUI_PACKAGE.findall(tree)


def markdown_lines(path: Path) -> list[str]:
    lines = []
    fence = ""
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        match = FENCE.match(line)
        if fence:
            if (match and match[1][0] == fence[0] and len(match[1]) >= len(fence)
                    and not match[2].strip()):
                fence = ""
            lines.append("")
        elif match:
            fence = match[1]
            lines.append("")
        else:
            lines.append(line)
    return lines


def markdown_anchors(lines: list[str]) -> set[str]:
    anchors = set()
    heading_ids = set()
    suffixes: Counter[str] = Counter()
    previous = ""
    for line in lines:
        anchors.update(HTML_ANCHOR.findall(INLINE_CODE.sub("", line)))
        heading = ATX_HEADING.match(line)
        if heading or (previous.strip() and SETEXT_HEADING.fullmatch(line)):
            title = heading[1] if heading else previous.strip()
            title = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", title)
            title = html.unescape(re.sub(r"<[^>]+>", "", title)).strip().lower()
            slug = re.sub(r"[^\w\s-]", "", title).replace(" ", "-").replace("\t", "-")
            unique = slug
            while unique in heading_ids:
                suffixes[slug] += 1
                unique = f"{slug}-{suffixes[slug]}"
            heading_ids.add(unique)
            previous = ""
        else:
            previous = line
    return anchors | heading_ids


def link_destination(line: str, start: int) -> str:
    """Read a bare or angle-bracket destination, excluding its optional title."""
    if start < len(line) and line[start] == "<":
        closing = line.find(">", start + 1)
        return line[start + 1:closing] if closing >= 0 else ""
    end = start
    depth = 0
    while end < len(line):
        char = line[end]
        if char.isspace() or (char == ")" and depth == 0):
            break
        if char == "\\" and end + 1 < len(line):
            end += 2
            continue
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        end += 1
    return line[start:end]


def check_docs(root: Path) -> tuple[int, list[str]]:
    root = root.resolve()
    sources = [root / "README.md", *sorted((root / "docs").rglob("*.md"))]
    contents = {source: markdown_lines(source) for source in sources}
    anchors = {}
    errors = []
    checked = 0
    for source, lines in contents.items():
        for index, line in enumerate(lines):
            # Keep code span offsets and link text intact while hiding literal link syntax.
            line = INLINE_CODE.sub(lambda match: " " * len(match[0]), line)
            for match in LINK_START.finditer(line):
                if match[0].startswith("]") and "[" not in line[:match.start()]:
                    continue
                raw = link_destination(line, match.end())
                if match.end() == len(line) and index + 1 < len(lines):
                    raw = link_destination(lines[index + 1].lstrip(), 0)
                if not raw:
                    continue
                location = f"{source.relative_to(root).as_posix()}:{index + 1}"
                target = urlsplit(html.unescape(MARKDOWN_ESCAPE.sub(r"\1", raw)))
                if target.scheme or target.netloc or raw.startswith("//"):
                    continue
                checked += 1
                relative = unquote(target.path)
                if relative.startswith("/"):
                    path = root / relative.lstrip("/")
                else:
                    path = source.parent / relative if relative else source
                path = path.resolve()
                fragment = unquote(target.fragment)
                if not path.exists():
                    errors.append(f"{location}: missing target {raw}")
                elif fragment and path.suffix.lower() == ".md" and path.is_file():
                    if path not in anchors:
                        target_lines = contents[path] if path in contents else markdown_lines(path)
                        anchors[path] = markdown_anchors(target_lines)
                    if fragment not in anchors[path]:
                        errors.append(f"{location}: missing anchor {raw}")
    return checked, errors


def command_environment(root: Path) -> dict[str, str]:
    env = os.environ.copy()
    cargo_bin = Path.home() / ".cargo" / "bin"
    paths = env.get("PATH", "").split(os.pathsep)
    if cargo_bin.is_dir() and not any(Path(part).resolve() == cargo_bin.resolve() for part in paths):
        env["PATH"] = os.pathsep.join([str(cargo_bin), *filter(None, paths)])
    if os.name == "nt" and "GPUI_FXC_PATH" not in env:
        kits = Path(r"C:\Program Files (x86)\Windows Kits\10\bin")
        candidates = [
            sdk / "x64" / "fxc.exe" for sdk in kits.glob("*")
            if re.fullmatch(r"\d+(?:\.\d+)*", sdk.name) and (sdk / "x64" / "fxc.exe").is_file()
        ]
        if candidates:
            env["GPUI_FXC_PATH"] = str(max(
                candidates, key=lambda file: tuple(map(int, file.parents[1].name.split(".")))
            ))
    env.setdefault("RUST_TEST_THREADS", "4")
    sidecar = root / "target" / "release" / ("tinymist.exe" if os.name == "nt" else "tinymist")
    if sidecar.is_file():
        env.setdefault("TYPEDITOR_TINYMIST_PATH", str(sidecar))
    return env


@dataclass
class Result:
    name: str
    status: str = "pass"
    duration_s: float = 0.0
    commands: list[list[str]] = field(default_factory=list)
    summary: list[str] = field(default_factory=list)
    counts: dict[str, int] = field(default_factory=dict)
    error_tail: str = ""

    def fail(self, message: str, tail: str = "") -> None:
        self.status = "fail"
        self.error_tail = "\n".join(filter(None, (self.error_tail, message, tail)))[-TAIL_LIMIT:]


@dataclass
class CommandOutput:
    code: int
    tail: str


def command(
    root: Path, env: dict[str, str], result: Result, *args: str,
    observe: Callable[[bytes], None] | None = None,
    acceptable: tuple[int, ...] = (0,),
) -> CommandOutput:
    result.commands.append(list(args))
    tail = bytearray()
    executable = shutil.which(args[0], path=env.get("PATH"))
    if executable is None:
        result.fail(f"{args[0]} was not found on PATH")
        return CommandOutput(127, "")
    with subprocess.Popen(
        (executable, *args[1:]), cwd=root, env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    ) as process:
        with process.stdout as stream:
            for raw in iter(lambda: stream.readline(TAIL_LIMIT), b""):
                tail.extend(raw)
                del tail[:-TAIL_LIMIT]
                if observe is not None:
                    observe(raw)
        code = process.wait()
    output = tail.decode("utf-8", errors="replace").strip("\r\n")
    if code not in acceptable:
        result.fail(f"{shlex.join(args)} exited {code}", output)
    return CommandOutput(code, output)


def status_snapshot(run: Callable, result: Result) -> str | None:
    digest = hashlib.sha256()
    entries = 0

    def observe(raw: bytes) -> None:
        nonlocal entries
        digest.update(raw)
        entries += raw.count(b"\n")

    output = run("git", "--no-optional-locks", "status", "--short", observe=observe)
    if output.code:
        return None
    result.counts["status_entries"] = entries
    result.summary.append(f"{entries} Git status entries")
    if output.tail:
        result.summary.append(output.tail)
    return digest.hexdigest()


def count_tests(run: Callable, result: Result, args: list[str], expected: int | None = None) -> None:
    counts = Counter(passed=0, failed=0, ignored=0)
    skipped = False

    def observe(raw: bytes) -> None:
        nonlocal skipped
        line = raw.decode("utf-8", errors="replace")
        match = TEST_RESULT.match(line)
        if match:
            counts.update(dict(zip(("passed", "failed", "ignored"), map(int, match.groups()))))
        skipped |= "test skipped" in line.lower()

    output = run(*args, observe=observe)
    for key, value in counts.items():
        result.counts[key] = result.counts.get(key, 0) + value
    if output.code == 0 and expected is not None:
        if counts["passed"] != expected or counts["ignored"] or skipped:
            result.fail(
                f"{shlex.join(args)} expected {expected} executed tests, "
                f"got {counts['passed']} passed and {counts['ignored']} ignored"
                + (" with a skip message" if skipped else ""),
                output.tail,
            )


def report_path(root: Path, run: Callable, requested: Path) -> Path:
    destination = requested.absolute()
    if destination.is_symlink() or destination.is_dir():
        raise GateError("JSON report destination must be a regular file path")
    file = destination.resolve()
    if not file.is_relative_to(root):
        return file
    if not file.is_relative_to(root / "target"):
        raise GateError("write JSON outside the repository or in ignored target/")
    target = root / "target"
    if any((parent / ".git").exists() for parent in file.parents if parent.is_relative_to(target)):
        raise GateError(f"JSON report destination belongs to a nested repository ({file})")
    ignored = run("git", "check-ignore", "--quiet", "--", str(file), acceptable=(0, 1))
    if ignored.code != 0:
        raise GateError(f"JSON report destination must be ignored and untracked ({file})")
    return file


def write_report(path: Path, profile: str, results: list[Result]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    content = {"profile": profile, "gates": [asdict(result) for result in results]}
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", dir=path.parent, delete=False,
        ) as stream:
            temporary = Path(stream.name)
            json.dump(content, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
        temporary.replace(path)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def print_results(results: list[Result]) -> None:
    print("| Gate | Status | Seconds | Summary |")
    print("| --- | --- | ---: | --- |")
    for result in results:
        summary = " · ".join(item for item in result.summary if "\n" not in item)
        if result.counts and result.name == "tests":
            counts = ", ".join(f"{value} {key}" for key, value in result.counts.items())
            summary = " · ".join(filter(None, (summary, counts)))
        summary = summary.replace("|", r"\|")
        print(f"| {result.name} | {result.status.upper()} | {result.duration_s:.2f} | {summary} |")
    for result in results:
        if result.error_tail:
            print(f"\n[{result.name}]\n{result.error_tail}")


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("full", "slice"), default="full")
    parser.add_argument("--crates", help="comma-separated Cargo package names for the slice")
    parser.add_argument("--quiet-pass", action="store_true", help="suppress gate start messages")
    parser.add_argument("--json", type=Path, metavar="PATH")
    parser.add_argument("--manifest", type=Path)
    parser.add_argument("--check-protected", metavar="BASE_REF")
    parser.add_argument("--skip-live-tinymist", action="store_true")
    args = parser.parse_args(argv)
    full = args.profile == "full"
    if full and args.crates is not None:
        parser.error("--crates applies only to --profile slice")
    crates = list(dict.fromkeys((name.strip() for name in (args.crates or "").split(","))))
    if not full and not all(re.fullmatch(r"[A-Za-z0-9_-]+", name) for name in crates):
        parser.error("--profile slice requires nonempty comma-separated Cargo package names")

    env = command_environment(ROOT)
    configured = env.get("TYPEDITOR_TINYMIST_PATH")
    if configured:
        # Cargo starts each harness in its package directory.
        env["TYPEDITOR_TINYMIST_PATH"] = str(Path(configured).absolute())
    results: list[Result] = []
    package_args = [value for name in crates for value in ("-p", name)] if not full else ["--workspace"]

    def gate(name: str) -> tuple[Result, Callable, float]:
        result = Result(name)
        results.append(result)
        if not args.quiet_pass:
            print(f"Running {name}", flush=True)

        def run(*command_args: str, **kwargs) -> CommandOutput:
            return command(ROOT, env, result, *command_args, **kwargs)

        return result, run, monotonic()

    # Each group records its own failures. Post-integrity also runs if a group raises.
    def evaluate(name: str, check: Callable) -> None:
        result, run, start = gate(name)
        try:
            check(result, run)
        except (GateError, OSError, ValueError) as error:
            result.fail(str(error))
        finally:
            result.duration_s = round(monotonic() - start, 3)

    before = None
    evidence = None

    def integrity(result: Result, run: Callable) -> None:
        nonlocal before, evidence
        before = status_snapshot(run, result)
        checks = [lambda: result.counts.update(charter_bytes=check_charter(ROOT / "AGENTS.md"))]
        if args.manifest is not None:
            def manifest() -> None:
                head = run("git", "rev-parse", "--verify", "HEAD")
                if head.code == 0:
                    result.counts["shots"] = verify_manifest(args.manifest, head.tail)
                    result.summary.append(f"Verified {result.counts['shots']} PNGs and both binaries")
            checks.append(manifest)
        if args.check_protected is not None:
            def protected() -> None:
                ref = run("git", "rev-parse", "--verify", "--end-of-options",
                          args.check_protected + "^{commit}")
                if ref.code == 0:
                    diff = run("git", "diff", "--no-ext-diff", "--name-status", ref.tail,
                               "--", "Cargo.lock", "LICENSE")
                    if diff.code == 0 and diff.tail:
                        result.fail(f"Protected files differ from {args.check_protected}", diff.tail)
                    elif diff.code == 0:
                        result.summary.append(f"Cargo.lock and LICENSE match {args.check_protected}")
            checks.append(protected)
        for check in checks:
            try:
                check()
            except (GateError, OSError, ValueError) as error:
                result.fail(str(error))
        if "charter_bytes" in result.counts:
            result.summary.append(f"AGENTS.md {result.counts['charter_bytes']:,} bytes")
        if args.json is not None:
            evidence = report_path(ROOT, run, args.json)

    def metadata_fmt(result: Result, run: Callable) -> None:
        if full:
            run("cargo", "metadata", "--offline", "--locked", "--format-version", "1")
        run("cargo", "fmt", "--all", "--", "--check")
        result.summary.append("Offline metadata and workspace formatting" if full else "Workspace formatting")

    def clippy(result: Result, run: Callable) -> None:
        base = ("cargo", "clippy", "--locked", "--all-targets")
        run(*base, *package_args, "--all-features", "--", "-D", "warnings")
        for crate, flags in HEADLESS.items():
            if full or crate in crates:
                run(*base, "-p", crate, "--no-default-features", *flags, "--", "-D", "warnings")
        result.summary.append(f"{len(result.commands)} strict Clippy commands")

    def gpui_free(result: Result, run: Callable) -> None:
        selected = [crate for crate in GPUI_FREE if full or crate in crates]
        if not selected:
            result.status = "skip"
            result.summary.append("No selected crate has a GPUI-free contract")
            return
        for crate in selected:
            matches: set[str] = set()

            def observe(raw: bytes) -> None:
                matches.update(gpui_matches(raw.decode("utf-8", errors="replace")))

            output = run("cargo", "tree", "--locked", "-e", "normal,build", "--charset", "ascii",
                         "-p", crate, *GPUI_FREE[crate], observe=observe)
            if matches:
                result.fail(f"{crate} depends on {', '.join(sorted(matches))}")
            elif output.code == 0 and not output.tail:
                result.fail(f"{crate} returned an empty dependency tree")
        result.summary.append(f"{len(selected)} dependency trees checked")

    def tests(result: Result, run: Callable) -> None:
        selected = [crate for crate in LIVE_TESTS if full or crate in crates]
        base = ["cargo", "test", "--locked"]
        unit_args = [*base, *package_args, "--all-features"]
        skips = []
        if args.skip_live_tinymist:
            skips = [value for crate in selected for name, _, _ in LIVE_TESTS[crate]
                     for value in ("--skip", name)]
        count_tests(run, result, [*unit_args, "--", *skips] if skips else unit_args)
        if full:
            count_tests(run, result, [*base, "-p", "typeditor-app", "--all-features", "--lib",
                                     "every_text_key_has_a_production_reference"], expected=1)
        if not selected:
            return
        if args.skip_live_tinymist:
            result.summary.append("Live Tinymist tests skipped by request")
            return
        if not full:
            return
        configured = env.get("TYPEDITOR_TINYMIST_PATH")
        if not configured or not Path(configured).is_file():
            result.fail("Live tests require an existing TYPEDITOR_TINYMIST_PATH or target/release sidecar")
            return
        for crate in selected:
            for name, mode, expected in LIVE_TESTS[crate]:
                count_tests(run, result, [*base, "-p", crate, "--all-features", "--lib", name,
                                         "--", mode, "--test-threads=1", "--nocapture"], expected)
        result.summary.append("Live Tinymist tests run separately")

    def docs(result: Result, _run: Callable) -> None:
        checked, errors = check_docs(ROOT)
        result.counts.update(links=checked, broken=len(errors))
        result.summary.append(f"{checked} local links checked, {len(errors)} broken")
        if errors:
            result.fail("Broken Markdown links", "\n".join(errors))

    def post_integrity(result: Result, run: Callable) -> None:
        after = status_snapshot(run, result)
        if before is None or after is None:
            result.fail("Could not compare pre- and post-gate Git status")
        elif before != after:
            result.fail("Git status changed while gates were running", "\n".join(result.summary))

    try:
        for name, check in (
            ("integrity", integrity), ("metadata_fmt", metadata_fmt), ("clippy", clippy),
            ("gpui_free", gpui_free), ("tests", tests), ("docs", docs),
        ):
            evaluate(name, check)
    finally:
        evaluate("post_integrity", post_integrity)
    if evidence is not None:
        try:
            write_report(evidence, args.profile, results)
        except OSError as error:
            results[-1].fail(f"Could not write JSON report ({error})")
    print_results(results)
    return int(any(result.status == "fail" for result in results))


if __name__ == "__main__":
    sys.stdout.reconfigure(errors="backslashreplace")
    raise SystemExit(main())
