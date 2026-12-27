"""Check document lengths and local Markdown links without fetching link targets."""

import argparse
import re
from collections.abc import Callable, Iterator
from functools import cache
from pathlib import Path
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt
from markdown_it.token import Token

LINE_LIMIT = 500
ENTRY_POINTS = ("README.md", "CONTRIBUTING.md")
IGNORED_DIRS = {"target", "build", "dist", "node_modules", "scratch", "generated"}


def documents(root: Path) -> Iterator[Path]:
    for name in ENTRY_POINTS:
        yield root / name
    for directory in ("docs", "perf"):
        for path in sorted((root / directory).rglob("*.md")):
            if not any(
                part.startswith(".") or part in IGNORED_DIRS
                for part in path.parent.relative_to(root).parts
            ):
                yield path
    # Other Markdown in crates includes model prompts and test fixtures.
    for pattern in (
        "AGENTS.md",
        "apps/*/README.md",
        "crates/*/README.md",
        "crates/*/tests/examples/README.md",
        ".claude/skills/*/SKILL.md",
        "crates/ev-server/skills/*/SKILL.md",
    ):
        yield from sorted(root.glob(pattern))


def anchors(tokens: list[Token]) -> set[str]:
    used = set()
    next_suffix: dict[str, int] = {}
    for index, token in enumerate(tokens):
        if token.type != "heading_open":
            continue
        children = tokens[index + 1].children or []
        title = "".join(
            child.content
            for child in children
            if child.type in {"text", "code_inline", "image"}
        ).lower()
        base = re.sub(r"[^\w -]", "", title).replace(" ", "-")
        candidate = base
        if candidate in used:
            suffix = next_suffix.get(base, 1)
            while (candidate := f"{base}-{suffix}") in used:
                suffix += 1
            next_suffix[base] = suffix + 1
        used.add(candidate)
    return used


def links(tokens: list[Token]) -> Iterator[tuple[int, str]]:
    for token in tokens:
        if token.type != "inline":
            continue
        number = token.map[0] + 1
        for child in token.children or []:
            if child.type == "link_open":
                yield number, child.attrGet("href")
            elif child.type == "image":
                yield number, child.attrGet("src")


def link_error(
    root: Path,
    document: Path,
    destination: str,
    anchors_of: Callable[[Path], set[str]],
) -> str | None:
    parsed = urlsplit(destination)
    if parsed.scheme or parsed.netloc:
        return None
    path = unquote(parsed.path)
    if "\x00" in path:
        return f"invalid local target {destination}"
    if path.startswith("/"):
        target = root / path.lstrip("/")
    elif path:
        target = document.parent / path
    else:
        target = document
    target = target.resolve()
    if not target.is_relative_to(root) or not target.exists():
        return f"missing local target {destination}"
    if (
        parsed.fragment
        and target.suffix == ".md"
        and (not target.is_file() or unquote(parsed.fragment) not in anchors_of(target))
    ):
        return f"missing heading {destination}"
    return None


def check(root: Path) -> list[str]:
    root = root.resolve()
    parser = MarkdownIt("commonmark").enable("table")

    @cache
    def summarize_document(path: Path) -> tuple[int, set[str], list[tuple[int, str]]]:
        text = path.read_text(encoding="utf-8")
        # read_text normalizes CRLF and CR; Unicode separators stay in the line.
        line_count = text.count("\n")
        if text and not text.endswith("\n"):
            line_count += 1
        tokens = parser.parse(text)
        return line_count, anchors(tokens), list(links(tokens))

    def anchors_of(target: Path) -> set[str]:
        return summarize_document(target)[1]

    errors = []
    for document in documents(root):
        name = document.relative_to(root)
        if not document.is_file():
            errors.append(f"{name}:1: missing document")
            continue
        count, _, destinations = summarize_document(document.resolve())
        limited = name.parts[0] == "docs" or name.as_posix() in ENTRY_POINTS
        if limited and count > LINE_LIMIT:
            errors.append(
                f"{name}:{LINE_LIMIT + 1}: {count} lines; limit is {LINE_LIMIT}"
            )
        for number, destination in destinations:
            if error := link_error(root, document, destination, anchors_of):
                errors.append(f"{name}:{number}: {error}")
    return errors


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root", type=Path, default=Path(__file__).resolve().parent.parent
    )
    args = parser.parse_args()
    errors = check(args.root)
    for error in errors:
        print(error)
    if errors:
        raise SystemExit(1)
    print("documentation lengths and local links pass")


if __name__ == "__main__":
    main()
