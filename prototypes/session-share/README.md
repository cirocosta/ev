# EV Live Collaboration: interactive prototype

Open `index.html` in a browser. It is one offline HTML file: no package installs, server, account, external images, or network calls. The shown URL is an invented `.example` address, not a live invite. The web mock uses a shadcn-inspired visual vocabulary; production should use real shadcn/ui components. The phone scene shows a native-style app-link concept, not an installed iOS app.

## Walk through

1. **Host / Share.** Copy the synthetic invite. Cancel or confirm removing a viewer. Close/reopen the share dialog. End sharing to clear access without stopping the host's session.
2. **Browser / Join.** Click **Watch live** to join without an account or installation, or choose **Open in EV for iPhone** to try the simulated app-link path.
3. **Browser / Live.** Focus the activity pane and scroll with the wheel or arrow/Page keys; click **Simulate new event** in the prototype footer. Your scroll stays put. Press **End** or **Follow live** to jump to the tail. The host and native phone aren't affected by your browser's scroll.
4. **Reconnect / end.** **Simulate network drop** from the live viewer. Retry manually or wait for the local simulated retry. The old cursor and reading position survive temporary disconnect. Ending sharing is terminal: there is no retry or retained transcript in the ended state. The scene tab shows both states side by side for review.
5. **iPhone / Handoff.** Click **Open in EV** within the phone mock. Native Follow toggles independently. **Continue in browser** remains available; **Co-drive** is explicitly future, not a prompt/approve/tool action.

The gallery exports the exact initial art of the five scenes used inside the prototype. Four PNGs are 1380×900; the iPhone comparison is 1260×900, with two 400×720 device frames. Narrow screens crop the scripted invite, recovery, and app frames to the relevant panel; the wide desktop host and live panes remain horizontally scrollable. The exports do not represent production EV, native iOS, or browser/GPU performance.

## Rebuild and checks

`python build.py` regenerates the single HTML and vector exports. `python build.py --png` also PNG-renders with Inkscape; if installed, Pillow reduces opaque palette PNG size. `node qa.js` exercises the actual embedded script and selector contracts against the render trees; this is an offline DOM harness, not WebKit/Chromium acceptance. Local Chromium could not initialize an AF_UNIX socket in this workspace. PNGs were checked visually with the installed offscreen Inkscape renderer.


Engineering handoff: [#1237](https://github.com/cirocosta/ev/issues/1237).
