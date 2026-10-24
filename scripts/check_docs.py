"""Check document lengths and local Markdown links without fetching link targets."""

import argparse
import re
from pathlib import Path
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt


def anchors(tokens):
    used = set()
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
        suffix = 0
        while candidate in used:
            suffix += 1
            candidate = f"{base}-{suffix}"
        used.add(candidate)
    return used


def links(tokens):
    for token in tokens:
        if token.type != "inline":
            continue
        number = token.map[0] + 1
        for child in token.children or []:
            if child.type == "link_open":
                yield number, child.attrGet("href")
            elif child.type == "image":
                yield number, child.attrGet("src")


def check(root):
    root = root.resolve()
    documents = sorted((root / "docs").rglob("*.md"))
    documents.extend(root / name for name in ["README.md", "CONTRIBUTING.md"])
    errors = []
    cached_anchors = {}
    parser = MarkdownIt("commonmark")
    if not (root / "docs" / "README.md").is_file():
        errors.append("docs/README.md:1: missing documentation index")
    for document in documents:
        name = document.relative_to(root)
        if not document.is_file():
            errors.append(f"{name}:1: missing document")
            continue
        text = document.read_text(encoding="utf-8")
        count = len(text.splitlines())
        if count > 300:
            errors.append(f"{name}:301: {count} lines; limit is 300")
        for number, destination in links(parser.parse(text)):
            parsed = urlsplit(destination)
            if parsed.scheme or parsed.netloc:
                continue
            path = unquote(parsed.path)
            if path.startswith("/"):
                target = root / path.lstrip("/")
            elif path:
                target = document.parent / path
            else:
                target = document
            target = target.resolve()
            if not target.is_relative_to(root) or not target.exists():
                errors.append(f"{name}:{number}: missing local target {destination}")
                continue
            if parsed.fragment and target.suffix == ".md":
                if target not in cached_anchors:
                    cached_anchors[target] = anchors(
                        parser.parse(target.read_text(encoding="utf-8"))
                    )
                if unquote(parsed.fragment) not in cached_anchors[target]:
                    errors.append(f"{name}:{number}: missing heading {destination}")
    return errors


def main():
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
