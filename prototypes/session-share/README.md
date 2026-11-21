# EV live sharing prototype

Offline interaction and visual study for #1233. All content and links are
synthetic. Nothing contacts an EV server, redeems a real invite, or
installs an app.

Download `index.html` and open it in a browser. Use the scene chooser to
try host sharing, browser join, live read-only feed, recovery and ended
states, and the iPhone handoff concept. The five lossless WebP images are
exports of those same concept scenes, not screenshots of running EV.

Production direction: use shadcn/ui source for responsive web controls
and EV-specific transcript rendering; use native React Native controls
on iOS. Share the versioned guest protocol and reducer, not view code.
See the linked implementation issue in the pull request.
