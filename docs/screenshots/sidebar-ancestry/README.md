# Sidebar ancestry

Native macOS screenshots of a disposable scratch server and a release viewer
build with the `perf` feature, not SVG mockups. The seven sessions and their
messages are synthetic fixtures. No model or external service was called.
The application window is 1440 x 900 points, captured at 2x resolution without
its shadow. Wide screenshots use a 440-point sidebar; `narrow.png` uses 272.

- `expanded.png`: a selected grandchild agent, faint editor guides, indented
  normal-weight titles, and attention-only markers. Quiet rows have no vertices
  or always-visible metadata.
- `fork.png`: a real row click selects the fork; its provenance label and age are
  available on hover rather than permanently occupying the row.
- `hover.png`: only the pointed fork shows its kind, age, and archive action.
  Age and action have separate space; the existing hover card shows details.
- `collapsed.png`: a real leading-chevron click hides the grandchild without
  switching away from the fork. The hidden synthetic failure colors the parent
  disclosure; its descendant count is available on hover.
- `dark.png`: the expanded family using the existing dark palette.
- `narrow.png`: a real divider drag to the default sidebar width. Hidden metadata
  leaves the remaining width available for titles.

The synthetic failure is deliberate fixture data, not a failed UI check. These
screenshots establish native layout, navigation, attention, and folding;
they do not establish that nested agent execution has been enabled. Backend
execution permissions and archive ownership are unchanged by this UI change.
