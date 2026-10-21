# macOS readiness and distribution

The first step is a real app bundle, not a Dock icon applied to a bare
executable. This change adds a local `ev.app` with an ev-themed icon, bundled
CLI and viewer, and Finder startup through the existing server lifecycle.
It also prepares a ZIP and a Homebrew cask definition. It does not publish
a release, create a tap, or add GitHub Actions workflows.

Public distribution still needs Developer ID signing, notarization, a license
decision, and clean-machine testing. An ad-hoc signed local build is not a
trusted download. Do not tell users to disable Gatekeeper or remove quarantine
as an installation procedure.

## Identity

![The ev icon: ivory e and amber v on a charcoal tile](images/ev-icon.png)

The icon uses the viewer's warm charcoal, ivory, and amber palette from
[`theme.rs`](../view/crates/ev-view/src/theme.rs). The lowercase letters are
custom vector paths, not font glyphs. The rounded tile has transparent margins,
a restrained highlight, and a small shadow; it remains recognizable without
fine detail at Dock sizes.

The editable source is [`ev.svg`](../packaging/macos/ev.svg);
[`ev-small.svg`](../packaging/macos/ev-small.svg) draws the 16 and 32 pixel
sizes with larger, heavier letters, no shadow, and a light rim that keeps the
tile visible on dark backgrounds. The checked-in `ev.icns` contains standard
and Retina sizes from 16 through 1024 pixels.
The bundle identifier is `dev.ev.view`; keep it stable across releases because
macOS uses app identity for settings and permission attribution. The bundle's
display name is `ev`; the viewer executable remains `ev-view` for compatibility.

To regenerate the icon, install [librsvg](https://formulae.brew.sh/formula/librsvg)
for its `rsvg-convert` command, then run:

```sh
./packaging/macos/render-icon.sh
```

Icon rendering is a maintenance task. Building the bundle uses the checked-in
`.icns` and does not require librsvg.

## Build and inspect a local app

Use macOS with the [contribution prerequisites](../CONTRIBUTING.md), including
Rust and the Xcode command line tools. Run these commands from the repository
root:

```sh
make macos-app MACOS_VERSION=0.1.0 MACOS_BUILD=1
make macos-test
```

Use a three-component numeric release version and a numeric build number.
These are bundle metadata, not proof that a release exists. The CLI retains
its Git-derived build identity so the existing server compatibility checks
continue to work.

The build produces `dist/ev.app` and a versioned, architecture-labeled ZIP.
It builds for the host architecture; it does not make a universal binary or
cross-compile a tested Intel release. The CLI and viewer must have matching
architecture slices. The bundle and cask declare macOS 13.0 or newer: the
current Go CLI's Mach-O deployment target is 13.0, even though GPUI targets
an older OS. The packaging check rejects binaries with a higher target;
testing macOS 13 itself remains a release gate. Keep `make install` for the existing terminal-oriented
installation; the bundle target does not replace installed copies.

Open `dist/ev.app` in Finder, or run:

```sh
open dist/ev.app
```

The launch chain is bundle-relative and does not find ev through `PATH`:

```text
Finder: ev-launch
  exec: bundled ev view --exec
  reuse any running server of the same API, else start the bundled one
  exec: bundled ev-view
```

The server can outlive the viewer. Closing the viewer does not end coding
sessions. Unlike a terminal `ev`, the app launch never replaces a running
server of another build, so opening the app does not swap a server started
from a terminal for one with Finder's environment. Packaging must not
introduce a separate server or session store.

Bundling ev does not bundle Git, Tailscale, provider CLIs, or other development
tools. Finder does not inherit your interactive shell configuration. Test a
cold launch as well as a launch with an already-running server: the environment
of the process that first starts the server controls its tool environment.
Do not silently source a login shell to hide this distinction.

For startup diagnostics, launch the bundle executable from Terminal:

```sh
./dist/ev.app/Contents/MacOS/ev-launch
```

Server startup errors also point to the server log under `EV_STATE`, or the
default state directory. A native startup-error dialog and a discoverable log
viewer remain follow-up work.

## Prepare a Homebrew tap

Use an owned tap for the first releases. A core Homebrew cask submission is a
separate decision and is not required to offer a one-command installation.
Keep the cask in a future `cirocosta/homebrew-tap` repository under `Casks/ev.rb`.
Do not create that repository or advertise the install command until the
release asset and tap actually exist.

The local cask generator requires an exact archive, version, architecture, and
HTTPS download URL. It hashes the archive; it does not invent a checksum or
publish anything. For example, after preparing the matching release ZIP:

```sh
./packaging/macos/cask.sh \
  dist/ev-0.1.0-macos-arm64.zip 0.1.0 arm64 \
  https://github.com/cirocosta/ev/releases/download/v0.1.0/ev-0.1.0-macos-arm64.zip \
  > dist/ev.rb
```

The URL above is a proposed asset convention, not an available download.
For a public release, generate the cask only after signing, notarizing,
stapling, and creating the final archive. Any byte change requires a new
checksum. Download the published asset and compare its SHA-256 before updating
the tap.

The cask installs `ev.app` and exposes its `ev` and `ev-view` binaries. Do not
ship a competing formula with the same symlinks without a conflict policy.
Do not add `zap` rules that erase credentials, settings, sessions, or workspaces.
Uninstall should remove the application, not user work. Document how to stop
a running server before replacing/removing the app because its executable
lives inside the bundle.

Before publishing the tap:

1. Finish the release gates below and upload immutable, architecture-labeled assets.
2. Generate and review `Casks/ev.rb` against the actual downloaded asset.
3. Run `brew style` and `brew audit --cask --online` in the tap checkout.
4. Test install, first launch, upgrade, and uninstall on a clean user account.
5. Publish the tap and document the intended command: `brew install --cask cirocosta/tap/ev`.

`brew upgrade --cask ev` is the initial update mechanism. An in-app updater is
not required for this first channel. Never claim automatic updates or set
`auto_updates true` without implementing and validating an updater.

## Readiness inventory

Priorities describe the release sequence, not a promise that all items belong
in this PR. "Prepared" means local tooling exists; it does not mean a public
release passed validation.

| Priority | Area | Current state and next acceptance check |
| --- | --- | --- |
| P0 | App identity and icon | Prepared: stable bundle identifier, editable SVG, multi-resolution ICNS, explicit version/build metadata. Inspect Finder, Dock, app switcher, light/dark wallpaper, and 16/32-pixel readability. |
| P0 | Finder cold start | Prepared: bundled CLI starts/reuses the server before the viewer. Verify launch from a path containing spaces without development binaries on `PATH`, plus startup failure, repeated launch, and an already-running busy server. |
| P0 | Signing and Gatekeeper | Local ad-hoc signature only. Obtain an Apple Developer account and Developer ID Application certificate; sign nested code and the app with hardened runtime, notarize with `notarytool`, staple, and verify a quarantined download with `spctl` on a clean Mac. Do not use `--deep` as a substitute for signing each component. |
| P0 | License and redistribution | No root license is selected in this checkout. Choose the project license and audit bundled Rust/Go dependencies, fonts, and other assets. Preserve required notices and decide how to ship them before public release. |
| P0 | Microphone and privacy | Voice capture belongs to the Go server, not the Rust viewer. The bundle declares why ev needs a microphone, but that alone does not prove daemon TCC attribution. Test grant, denial, retry, restart, and app upgrade in the signed, quarantined bundle; review the hardened-runtime audio entitlement for the process that records. |
| P0 | Release artifacts | Prepared: native-architecture ZIP and cask generator. Define immutable version tags, release notes, SHA-256 publication, provenance, supported macOS versions, and a rollback procedure. No publishing or CI is added here. |
| P0 | Finder tool environment | Bundled components do not need shell `PATH`; external tools still do. Test Git/SSH, credentials, provider login and provider CLI paths from a fresh Finder-started server. Explain missing prerequisites in the UI rather than requiring shell troubleshooting. |
| P1 | Homebrew channel | Prepared locally, not published. Create the owned tap, validate the final download and cask, test upgrades with an active server, and document CLI/formula conflicts and uninstall behavior. |
| P1 | Architectures and OS floor | A host build is not universal support. Validate Apple Silicon and Intel separately before listing both; test the declared minimum macOS version on real systems/VMs. Compiler deployment targets alone do not prove runtime compatibility. |
| P1 | Standard menus | Settings and Quit exist, as do View and Go menus. Add About with the real release version, Hide/Hide Others/Show All, Edit commands with correct focus routing, Window commands, and Help. Do not create menu entries that do nothing. |
| P1 | Window lifecycle | Draft-protecting close/quit exists. Specify Cmd-W, Cmd-M, close-last-window, Dock reopen, repeated launch, and multiple-instance behavior. Reopen must not discard drafts or create a second state owner. |
| P1 | Accessibility | Not verified. Audit VoiceOver roles/names/values, sidebar navigation, icon-only buttons, approval/questions, text editing, modal focus restoration, and Full Keyboard Access. Native rendering alone does not establish accessibility. |
| P1 | Onboarding and error recovery | Add provider sign-in guidance, project/directory selection, actionable connection errors, retry, and a diagnostics path. First launch should not require a terminal or reveal credentials in logs. |
| P1 | Privacy and security communication | Explain which files and credentials ev reads, what reaches model providers, and how approvals work. The default permission mode is full access. Do not request Accessibility, Full Disk Access, or sandbox exceptions without a specific feature need. |
| P2 | Window polish | Preserve the existing system light/dark theme and native text composition. Restore screen-safe window bounds, use meaningful window titles, and test full screen, multiple displays, scale changes, contrast, and reduced motion. |
| P2 | Finder and external opening | Specify directory/file opening and single-instance routing before registering document types or URL schemes. Do not claim Open With or deep-link support based only on plist declarations. |
| P2 | Notifications and background work | Decide whether OS notifications and Dock badges complement the existing in-app notifications. Request permission in context, honor quiet settings, and preserve the choice to keep ordinary completed subagents quiet. Document that quitting the viewer leaves the server running. |
| P2 | Distribution beyond the tap | Consider a DMG and in-app updates after the ZIP/cask channel works. The Mac App Store and app sandbox are separate product/architecture decisions for an agent that runs tools and edits repositories, not prerequisites for Developer ID distribution. |

## Release verification record

For each candidate, record the version, commit, architecture, macOS version,
signature identity, notarization result, archive SHA-256, and installation
source. Keep source-build tests distinct from clean-machine distribution tests.

At minimum, cover:

- Finder launch of the extracted archive with no running server and a minimal environment.
- Existing compatible server, idle older server, and busy older server behavior.
- Correct Dock icon, app identity, menu activation, Quit, and repeated launch.
- Provider authentication, one local session, and a connection to another machine.
- Microphone grant/deny/retry with the actual signed server process.
- Unsaved drafts on close/quit, app restart, and safe Homebrew upgrade/uninstall.
- Offline first launch, missing tools, incompatible server, and readable diagnostics.
- VoiceOver, Full Keyboard Access, input methods, and system appearance changes.

## References

- [Apple: App icons](https://developer.apple.com/design/human-interface-guidelines/app-icons)
- [Apple: Distributing macOS apps](https://developer.apple.com/documentation/xcode/distributing-your-app-for-beta-testing-and-releases)
- [Apple: Notarizing macOS software before distribution](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
- [Apple: Microphone usage description](https://developer.apple.com/documentation/bundleresources/information-property-list/nsmicrophoneusagedescription)
- [Homebrew: Creating a tap](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap)
- [Homebrew: Cask cookbook](https://docs.brew.sh/Cask-Cookbook)
