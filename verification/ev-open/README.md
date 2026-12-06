# Desk local editor evidence

These are macOS arm64 Metal/CoreText captures of Desk's content area at the
PR's `10ee435b9` revision. A scripted host sends events to Desk's existing
offscreen renderer. The fixture creates real files in a temporary directory
and the local document routes read and write those files.

The captures cover the editor states below. The installed app's native
title bar, Launch Services focus, and the Zed comparison are outside this
harness.

## Standalone editor

The caret is at the start of `foo.md` in Insert mode. The test types
`Saved from Desk.` immediately and verifies all 120 saved bytes after Cmd-S.

![Standalone foo.md with its caret at line 1 in Insert mode](01-standalone.png)

## Workspace and file picker

The expanded tree shows the nested filename with spaces and opens it in an
editor tab. Start Agent Here is visible above the tree.

![Workspace tree expanded next to the editor for the nested text file](02-workspace.png)

Cmd-P matches the nested file. Confirming the result retains one file tab.

![File picker with one match for the nested file](03-file-picker.png)

## Markdown preview

Cmd-Shift-V opens the rendered preview. It contains the saved first line
followed by the heading and list from the file.

![Markdown preview showing the text saved in the earlier step](04-markdown-preview.png)

## Dirty close and external changes

The close request presents Save, Cancel, and Discard draft. The test
chooses Cancel and checks that the buffer stays dirty and the file still
contains the original bytes.

![Dirty editor and its save, cancel, and discard controls](05-dirty-close.png)

The test replaces the file externally, then presses Cmd-S. Desk shows the
conflict notice and preserves both the unsaved buffer and the external bytes.

![Dirty editor with the file-changed-on-disk warning](06-save-conflict.png)

## Reproduce

From this evidence checkout on macOS, pass a new or empty directory for the
artifacts. The script restores the source file it temporarily patches.

```sh
sh verification/ev-open/reproduce.sh "$(mktemp -d /tmp/ev-open-captures.XXXXXX)"
```
