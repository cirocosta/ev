# Companion sidebar screenshots

These are real native ev-view window captures from a scratch branch install,
using `scripts/companion-demo.py` and private state. The fixture conversation
explicitly labels all investigation evidence and measurements as synthetic;
these images do not claim a real checkout optimization or executed benchmark.

- `companion-overview.png`: Goal, Summary, and the four newest milestones.
- `companion-expanded.png`: the actual expanded inspector with all six milestones;
  a direct crop of the captured window, with no reconstructed content.
- `companion-source-navigation.png`: clicking the oldest milestone reveals its
  recorded source at the start of the conversation. Goal and Summary stay put.

Appearance uses `EV_VIEW_THEME=dark`; inspector width is 360 logical pixels.
The expanded capture folds the existing Title section to leave more room for
history. No shared server, personal conversation, or unrelated desktop window
was captured. See [the verification guide](../companion-demo.md) to reproduce.
