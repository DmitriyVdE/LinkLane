# Changelog

All notable changes to LinkLane are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- **Settings can't get lost.** A `settings.json` that couldn't be read was
  replaced by the defaults at the next save, losing the order, hotkeys and
  hidden browsers. LinkLane now writes the file in one step (a temporary file
  renamed over it), keeps a damaged file as `settings.json.bad`, and tries a
  read again when another program has the file open for a moment.

## [0.4.0] - 2026-12-07

### Added

- **Windows support.** The installer registers LinkLane as a browser, so you
  can pick it in Settings › Apps › Default apps (Preferences › General opens
  that page). The picker lists every browser registered with Windows, with
  its icon, and opens links in it, private windows included. Press Ctrl+C to
  copy the link. Opening a link in the background is macOS only.
- **Linked devices.** Open a link on another computer on your network that
  runs LinkLane, Mac or Windows. Link two computers once in Preferences ›
  Devices: turn on Allow linking on one, click Link on the other and type
  the 6-digit code. Linked computers that are online then show up in the
  picker under your browsers. Links go over TLS between the two computers
  only, are taken from private networks only (not over VPN tunnels), and
  LinkLane only uses the network for this while a computer is
  linked or the Devices tab is open.
- **Links to localhost work on linked devices.** A link to a dev server on
  `localhost`, or a sign-in page that sends you back to `localhost` (`az
  login`, `gcloud auth login`), opens on another computer and reaches this
  one: the other computer forwards the port here while it's needed. For a
  callback that isn't in the link, click **:port** next to the computer in
  the picker. Forwarded ports are listed in Preferences › Devices, with Stop.
- **Browser profiles.** Give a browser profile its own entry in the
  picker, so a link opens right in that profile: tick it in Preferences ›
  Apps › Browser profiles. Works for Chromium browsers (Chrome, Edge, Brave,
  Vivaldi) and Firefox-based ones (Firefox, Zen, LibreWolf), on macOS and
  Windows. Each profile entry has its own order, hotkey and Hide.

### Fixed

- **Factory reset works on the Mac.** Its confirmation never showed in the
  Mac's web view, so Reset did nothing; it now asks in the tab.
- **Reordering and hotkeys work right after a factory reset.** The reset
  emptied the saved browser list until LinkLane restarted, so a new order
  was dropped and hotkeys couldn't be set.

## [0.3.1] - 2026-12-04

### Fixed

- **The first link after LinkLane starts opens.** When a link started
  LinkLane, the picker missed it and the browser you picked showed the
  file system root (`file:///`) instead, or no picker showed at all. LinkLane
  now handles the link it was started with, the picker asks for the link
  when it loads, and LinkLane never hands an empty link to a browser.

## [0.3.0] - 2026-11-26

### Added

- **Seshboard in the picker.** If Seshboard is installed, it shows up next to
  your browsers. Picking it opens the link in the Browser panel of the
  Seshboard session in front. It needs a Seshboard version with
  `seshboard://open` links.
- **Check for updates from the app.** Open Preferences › About, or pick
  Check for Updates... in the menu bar. If a new version is available,
  LinkLane installs it and restarts.

## [0.2.0] - 2026-08-28

First public release. Everything below is what LinkLane does today; earlier
versions were never published.

### Added

- **A picker between the link and the browser.** Set LinkLane as your default
  browser and every URL — from mail, chat, a document, anywhere — raises a
  small floating window instead of going straight to whichever browser macOS
  happened to open last. Pick with a click, the arrow keys, or a hotkey.
- **Single-key hotkeys.** Assign any of `a`–`z` or `0`–`9` to a browser and
  one press sends the link there.
- **Private windows and background opens.** **Shift+Enter** opens the link in a
  private or incognito window (Chrome, Firefox, Edge, Brave, Safari and more),
  **Alt+Enter** opens it without pulling focus away from what you were doing,
  and **Cmd+C** copies the URL instead of opening it at all.
- **Menu bar access.** Restore the last URL, open whatever URL is on the
  clipboard, jump to preferences, or quit — LinkLane has no Dock icon and
  stays out of the way otherwise.
- **Preferences.** Drag browsers into the order you want them, hide the ones
  you never pick, assign hotkeys, rescan after installing something new, and
  set LinkLane as the default browser.
- **Over 40 browsers detected.** `/Applications` and `~/Applications` are
  scanned for Chrome, Firefox, Safari, Edge, Arc, Brave, Vivaldi, Zen, Opera,
  DuckDuckGo and the rest, with their real icons pulled from the app bundles
  and cached at startup.
- **The picker follows your cursor.** It opens on the monitor you are actually
  working on, and sizes itself to the number of browsers you kept visible.
- **Signed, notarized builds on the release page.** The macOS build is signed
  with a Developer ID certificate and notarized by Apple, so it opens without
  a Gatekeeper detour.
- **Homebrew install.** `brew install --cask estruyf/tap/linklane` fetches that
  same build and puts it in `/Applications`. Releases push the cask to the tap
  themselves, so the tap never lags behind the release page.

### Known limitations

- Apple Silicon only. The release job builds `aarch64-apple-darwin`, and the
  cask says so, so `brew install` on an Intel Mac stops with a clear reason
  rather than a failed download.
