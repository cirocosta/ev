# Experimental Linux Desk preview

`ev-view --linux-preview` opens the real Desk UI in an SDL2/X11 window.
The foreground thread owns input and the window. A graphics worker owns
the detached OpenGL context, uploads, drawing, and swap. Two reusable
frame packets bound the queue; while both are occupied, the UI services
input and leaves the next frame pending. SDL decodes X11 events, and a
private wake pipe wakes the foreground for application and worker work.

Build and try the [preview acceptance checks](ACCEPTANCE.md). The demo
uses synthetic data and needs no server. The same preview can connect to
an explicit local Unix socket. It runs until the window closes; Escape
is sent to Desk. It is opt-in, supports X11 at 1×, and does not change
macOS launch behavior.

[Historical results][results] and [recorded evidence](evidence/) come from
the previous renderer lab. They are not current acceptance results. The
lab also recorded [reference reuse][reference-reuse] and [selection][selection]
experiments. [The pre-cleanup tree][lab] contains the old recipes and tools.

[lab]: https://github.com/cirocosta/ev/tree/0fa83a0d7c8335000575283d108f2acd2f8fd487/perf/linux-desk
[results]: https://github.com/cirocosta/ev/blob/0fa83a0d7c8335000575283d108f2acd2f8fd487/perf/linux-desk/RESULTS.md
[reference-reuse]: https://github.com/cirocosta/ev/blob/0fa83a0d7c8335000575283d108f2acd2f8fd487/perf/linux-desk/evidence/reference-reuse/README.md
[selection]: https://github.com/cirocosta/ev/blob/0fa83a0d7c8335000575283d108f2acd2f8fd487/perf/linux-desk/evidence/selection/README.md
