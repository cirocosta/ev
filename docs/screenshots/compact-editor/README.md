# Compact session editor

Native macOS screenshots of a disposable scratch session, not mockups.
The fixture is a copy of editor source named `editor.rs` under `/tmp`.

- `before.png`: the previous multi-row header.
- `after.png`: Conversation / filename switch and overflow actions.
- `unsaved.png`: Ctrl+W keeps the session and offers Save / Cancel / Discard.
- `returned.png`: successful `:wq` returns to the conversation composer.

The first three are identically cropped from a 1440 × 900 point window
and downsampled; the last shows the whole window. These contain fixture
data only. The saved scratch edit was also verified on disk.
