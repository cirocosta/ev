"""Regression checks for the documentation gate's supported Markdown syntax."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from check_docs import MarkdownIt, check


class DocumentationChecks(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / "docs").mkdir()
        for name in ["README.md", "CONTRIBUTING.md", "docs/README.md"]:
            self.write(name, "# Guide\n")

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text, encoding="utf-8")

    def test_links_in_tables_outside_docs_are_checked_without_line_limits(self):
        self.write(
            "perf/example/README.md",
            "# Evidence\n\n| file |\n| --- |\n| [missing](missing.md) |\n"
            + "text\n" * 501,
        )
        errors = check(self.root)
        self.assertEqual(len(errors), 1)
        self.assertIn(
            "perf/example/README.md:5: missing local target missing.md", errors[0]
        )

    def test_repository_readmes_are_checked(self):
        paths = [
            "apps/ios/README.md",
            "crates/ev-mermaid/tests/examples/README.md",
        ]
        for path in paths:
            self.write(path, "[missing](missing.md)\n")
        self.assertCountEqual(
            check(self.root),
            [f"{path}:1: missing local target missing.md" for path in paths],
        )

    def test_scratch_and_generated_directories_are_excluded(self):
        for directory in [".ev.local", ".agi.local", "scratch", "generated", "target", "build"]:
            self.write(f"perf/{directory}/example.md", "[missing](missing.md)\n")
        self.assertEqual(check(self.root), [])

    def test_local_links_and_duplicate_heading_fragments(self):
        self.write("docs/a b.md", "# A `heading`\n## A heading\n")
        self.write(
            "docs/README.md",
            "[first](a%20b.md#a-heading)\n[again](/docs/a%20b.md#a-heading-1)\n",
        )
        self.assertEqual(check(self.root), [])
        self.write("docs/README.md", "[bad](a%20b.md#missing)\n")
        self.assertIn("missing heading", check(self.root)[0])

    def test_local_link_queries_do_not_change_path_or_heading_checks(self):
        self.write("docs/other.md", "# Topic\n")
        self.write(
            "docs/README.md",
            "# Guide\n\n[other](other.md?view=full#topic)\n\n"
            "[self](?view=full#guide)\n\n[bad](other.md?view=full#absent)\n",
        )
        self.assertEqual(
            check(self.root),
            ["docs/README.md:7: missing heading other.md?view=full#absent"],
        )

    def test_heading_suffixes_skip_anchors_allocated_by_other_titles(self):
        self.write("docs/README.md", "# A-2\n# A\n# A\n# A\n# A-1\n")
        self.write(
            "README.md",
            "\n".join(
                f"[section](docs/README.md#{anchor})"
                for anchor in ("a-2", "a", "a-1", "a-3", "a-1-1")
            ),
        )
        self.assertEqual(check(self.root), [])

    def test_scan_and_fragment_lookup_share_one_parse_per_document(self):
        self.write("README.md", "[later](docs/README.md#guide)\n")
        self.write("docs/README.md", "# Guide\n\n[self](#guide)\n")
        parse = MarkdownIt.parse
        with patch.object(MarkdownIt, "parse", autospec=True, side_effect=parse) as spy:
            self.assertEqual(check(self.root), [])
        self.assertEqual(spy.call_count, 3)

    def test_fragment_checks_see_heading_changes_between_runs(self):
        self.write("README.md", "[section](docs/README.md#guide)\n")
        self.assertEqual(check(self.root), [])
        self.write("docs/README.md", "# Updated\n")
        self.assertEqual(
            check(self.root), ["README.md:1: missing heading docs/README.md#guide"]
        )

    def test_markdown_directory_has_no_heading_fragments(self):
        (self.root / "folder.md").mkdir()
        self.write(
            "docs/README.md", "[folder](/folder.md)\n\n[section](/folder.md#topic)\n"
        )
        self.assertEqual(
            check(self.root), ["docs/README.md:3: missing heading /folder.md#topic"]
        )

    def test_images_and_reference_links_check_the_target(self):
        self.write(
            "docs/README.md",
            "![image](absent.png)\n[reference][page]\n\n[page]: absent.md\n",
        )
        errors = check(self.root)
        self.assertEqual(len(errors), 2)
        self.assertIn("absent.png", errors[0])
        self.assertIn("absent.md", errors[1])

    def test_fenced_and_inline_code_and_external_links_are_ignored(self):
        self.write(
            "docs/README.md",
            "```md\n[missing](absent.md)\n```\n`[code](absent.md)`\n[web](https://example.com/missing)\n",
        )
        self.assertEqual(check(self.root), [])

    def test_line_limit_is_inclusive_and_covers_root_entry_points(self):
        readme = self.root / "README.md"
        for newline in (b"\n", b"\r\n", b"\r"):
            with self.subTest(newline=newline):
                line = b"line" + newline
                readme.write_bytes(line * 500)
                self.assertEqual(check(self.root), [])
                readme.write_bytes(line * 501)
                self.assertEqual(
                    check(self.root), ["README.md:501: 501 lines; limit is 500"]
                )

    def test_line_limit_counts_physical_lines(self):
        at_limit = "line\n" * 499 + "line\u2028continues"
        self.write("README.md", at_limit)
        self.assertEqual(check(self.root), [])
        self.write("README.md", at_limit + "\nlast line")
        self.assertEqual(check(self.root), ["README.md:501: 501 lines; limit is 500"])

    def test_reference_labels_normalize_internal_whitespace(self):
        self.write(
            "docs/README.md", "[broken][page   name]\n\n[page name]: absent.md\n"
        )
        self.assertIn("absent.md", check(self.root)[0])

    def test_linked_heading_uses_visible_text(self):
        self.write("docs/other.md", "# Other\n")
        self.write("docs/README.md", "# [Intro](other.md)\n[section](#intro)\n")
        self.assertEqual(check(self.root), [])

    def test_balanced_parentheses_in_link_destination(self):
        self.write("docs/a(b).md", "# File\n")
        self.write("docs/README.md", "[file](a(b).md)\n")
        self.assertEqual(check(self.root), [])

    def test_invalid_local_path_does_not_abort_the_remaining_link_checks(self):
        self.write("docs/README.md", "[invalid](file%00.md)\n\n[missing](absent.md)\n")
        self.assertEqual(
            check(self.root),
            [
                "docs/README.md:1: invalid local target file%00.md",
                "docs/README.md:3: missing local target absent.md",
            ],
        )

    def test_missing_files_and_paths_outside_checkout_fail(self):
        self.write(
            "docs/README.md", "[missing](absent.md)\n[outside](../../absent.md)\n"
        )
        self.assertEqual(len(check(self.root)), 2)

    def test_local_links_follow_only_symlinks_within_the_checkout(self):
        self.write("docs/inside.txt", "inside\n")
        (self.root / "docs/inside-link.txt").symlink_to("inside.txt")
        with tempfile.TemporaryDirectory() as outside:
            target = Path(outside) / "outside.txt"
            target.write_text("outside\n", encoding="utf-8")
            (self.root / "docs/outside-link.txt").symlink_to(target)
            self.write(
                "docs/README.md",
                "[inside](inside-link.txt)\n\n[outside](outside-link.txt)\n",
            )
            self.assertEqual(
                check(self.root),
                ["docs/README.md:3: missing local target outside-link.txt"],
            )


if __name__ == "__main__":
    unittest.main()
