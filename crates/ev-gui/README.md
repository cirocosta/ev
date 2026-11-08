# ev-gui

ev's own UI framework, which the viewer draws with. It runs on macOS
(Metal, CoreText, AppKit), plus a headless test platform that runs
anywhere.

It started as Zed's gpui 0.2.2 (Apache-2.0; see LICENSE-APACHE), cut to
the macOS and test platforms, and its helper crates are vendored next to
it as `ev-gui-*`. From here it is ev's: its interfaces and internals
change for ev's needs, with the goal of the fastest renderer ev can
have for very large sessions, many sessions at once, and many windows.

[Performance](../../docs/ev-gui/performance.md) describes current costs
and how `ev-view perf` measures them on macOS.
