# EV session sharing prototype

The [five design references](index.html) were redrawn after using the Linux EV
Desk app. They use the warm palette, Plex typography, and tab, popup, and feed
rhythm from [the EV Desk design system](../../docs/ev-desk/design-system.md).
Open `index.html` in a local browser to see the gallery. The images are design
mockups, not captures of shipped web or iOS software.

- **Host:** compact Share popover attached to the active session's tab,
  with a reusable link and an explicit End sharing action. This is a proposal,
  not a live desktop implementation.
- **Guest:** invite and flat read-only transcript, no dashboard, no composer.
  Clickable sharing behavior lives in the separate [web prototype](web/README.md).
- **Reconnect:** keep what can still be read; only End clears the viewer.
- **iPhone:** Safari stays usable; the native mock previews Universal Link
  handoff. No React Native build is shipped here.

For the running browser prototype and verification, see [web](web/README.md),
[contract](contract/README.md), [transport](transport/README.md), and
[bench](bench/README.md). The loopback mode uses only synthetic data. The Rust
projection is not connected to a real session or external share endpoint.

Rebuild the mock artwork with `python3 prototypes/session-share/render.py` after
installing Pillow. It reads unmodified IBM Plex files vendored in the repository.
