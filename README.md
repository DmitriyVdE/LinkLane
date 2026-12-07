# LinkLane

> Every link finds its lane to the right browser.

LinkLane is a browser picker for macOS and Windows that lets you choose which browser opens your links — every time. Set it as your default browser and whenever you click a URL (from email, chat, documents, etc.), a lightweight picker appears so you can route the link to the right browser instantly.

## Features

- **Browser Picker** — A compact floating window appears on the active monitor whenever a URL is opened. Select a browser with a click, keyboard arrow keys, or an assigned hotkey.
- **Hotkeys** — Assign a single-key shortcut (a–z, 0–9) to any browser for instant, one-press launching.
- **Private / Incognito Mode** — Press **Shift+Enter** to open the URL in a private window (supports Chrome, Firefox, Edge, Brave, Safari, and more).
- **Browser Profiles** — Give a browser profile its own entry (Chrome "Work", a Firefox profile) in **Preferences → Apps → Browser profiles**, so links open right in that profile. Works for Chrome, Edge, Brave, Vivaldi and other Chromium browsers, and for Firefox, Zen, LibreWolf and other Firefox-based browsers, on macOS and Windows. A profile entry has its own order, hotkey and Hide, and always opens in front.
- **Background Launch** — Press **Alt+Enter** to open the link without switching focus to the browser (macOS only).
- **Copy URL** — Press **Cmd+C** (**Ctrl+C** on Windows) from the picker to copy the current URL to the clipboard.
- **System Tray** — Restore the last URL, open a URL from the clipboard, access preferences, or quit — all from the menu bar (the notification area on Windows).
- **Preferences** — Reorder browsers via drag-and-drop, hide browsers you don't use, assign hotkeys, rescan for newly installed apps, and set LinkLane as the default browser.
- **Multi-Monitor Support** — The picker always appears on the monitor where your cursor is.
- **40+ Browsers** — Detects Chrome, Firefox, Safari, Edge, Arc, Brave, Vivaldi, Zen, Opera, DuckDuckGo, and many more from `/Applications` and `~/Applications`. On Windows, every browser registered with Windows shows up.
- **Linked devices** — Open a link on another computer on your network that runs LinkLane: linked computers show up in the picker under your browsers. See [Linked devices](#linked-devices).
- **Seshboard** — If [Seshboard](https://github.com/estruyf/seshboard) is installed, it shows up like a browser and opens the link in Seshboard's Browser panel. It needs a Seshboard version with `seshboard://open` links.
- **Auto Icon Extraction** — App icons are extracted from macOS bundles or Windows executables and cached at startup.

## Linked devices

Send a link to LinkLane on another computer on the same network, Mac or Windows. Online linked computers show up in the picker under your browsers; picking one opens the picker on that computer with the link.

To link two computers:

1. On both, open **Preferences → Devices**.
2. On the computer you want to link with, turn on **Allow linking**. It turns off by itself after 2 minutes, after a link, and when you leave the tab.
3. On the other computer, click **Link** next to it under **On this network**, and type the 6-digit code it shows.

**Unlink** removes the link on both computers. If the other one is offline, it's told when both are back on the network (LinkLane keeps trying for 30 days). If it sends a link here first, it finds out from the answer.

How it works:

- LinkLane only uses the network for this while a computer is linked or the Devices tab is open. Otherwise it doesn't listen or announce itself.
- Computers find each other with mDNS (Bonjour) on local-network adapters only, not over VPN tunnels. They listen on port 47821 by default; you can pick another one in the Devices tab (useful for a firewall rule).
- A computer only takes connections on its local-network addresses, from private network addresses: the same network, or another one routed to it (such as a second VLAN at home). Connections from a VPN tunnel's network, from Tailscale-style 100.64.x.x addresses and from the internet are refused.
- Linked computers talk over TLS 1.3 with their own certificates and only accept each other's. The code is checked with SPAKE2, so it never goes over the network. After 3 failed tries (a wrong code, or a request given up), Allow linking turns off until you turn it on again. Cancel on a request turns it off too.
- Only `http` and `https` links are sent, up to 63 KB.

### Links to localhost

A link to `localhost` sent to a linked computer works there too: that computer forwards the port back to this one.

- **Dev servers:** a link like `http://localhost:5173` opens the dev server running on this computer.
- **Sign-ins from the command line:** tools like `az login` or `gcloud auth login` open a sign-in page that sends you back to `http://localhost:PORT` at the end. Send that page to another computer, sign in there, and the tool here gets the callback.
- If the callback isn't in the link (some apps register it in advance), click **:port** next to the computer in the picker and type the port.

How it works:

- Before it opens the link, the other computer listens on its own `localhost` (127.0.0.1 and ::1, never its network address) on that port, and passes each connection to this computer over its own TLS connection. The link stays `localhost`, so cookies and sign-ins behave as they do here.
- Only the computer you sent the link to can use the port, and only for a while: a sign-in's port closes 30 seconds after it was used, or after 10 minutes, a dev server's after an hour without connections. **Preferences → Devices** lists forwarded ports on both computers, with **Stop**, which ends the forward on both.
- If the port is in use on the other computer, the link isn't opened there and you see why.
- `https://localhost` works too, but the other computer's browser has to trust the dev certificate.

If a computer doesn't show up:

- **Windows:** let LinkLane through Windows Firewall for the network type you're on (Windows Security › Firewall & network protection › Allow an app through firewall). A Public network works too.
- **macOS:** allow LinkLane in System Settings › Privacy & Security › Local Network.
- **VPN:** allow local network access in the VPN app (for NordVPN: "Allow LAN discovery").

## Keyboard Shortcuts

| Key | Action |
| --- | --- |
| ↑ / ↓ | Navigate browsers |
| Enter | Open in selected browser |
| Shift+Enter | Open in private / incognito mode |
| Alt+Enter | Open in background (macOS) |
| Cmd+C / Ctrl+C | Copy URL to clipboard |
| Escape | Close the picker |
| a–z / 0–9 | Launch the browser assigned to that hotkey |

## Install

```bash
brew install --cask estruyf/tap/linklane
```

Or download the `.dmg` from the [latest release](https://github.com/estruyf/LinkLane/releases/latest). Builds are Apple Silicon only.

On Windows, download and run `LinkLane_<version>_x64-setup.exe` from the latest release. The installer is not signed yet, so SmartScreen may warn about it the first time.

## Updates

LinkLane checks for updates only when you ask. Open **Preferences → About** and click **Check for updates**, or pick **Check for Updates...** in the menu bar. If a new version is available, click **Install and restart**.

## Getting Started

### Prerequisites

- macOS, or Windows 10/11 with the [Visual Studio C++ build tools](https://tauri.app/start/prerequisites/#windows)
- [Node.js](https://nodejs.org/) (LTS)
- [Rust](https://www.rust-lang.org/tools/install)
- [Tauri CLI](https://tauri.app/)

### Development

```bash
# Install dependencies
npm install

# Run in development mode
npm run tauri dev
```

### Build

```bash
npm run tauri build
```

The built `.dmg` will be in `src-tauri/target/release/bundle/dmg/`.

The build also signs an update bundle for the in-app updater, so it needs the updater's private key:

```bash
export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/linklane.key)"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="<the key's password>"
```

If you don't have the key, build without the update bundle:

```bash
npm run tauri build -- --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

## Setting as Default Browser

Open **Preferences → General** and click the button to set LinkLane as your default browser. macOS will open System Settings for confirmation. Windows doesn't let apps make themselves the default browser, so LinkLane opens its page in Settings › Apps › Default apps: click **Set default** there. Once set, all URL opens are routed through LinkLane.

## Configuration

Settings are stored at `~/Library/Application Support/com.eliostruyf.linklane/settings.json` and include browser order, visibility, hotkey assignments, and picker window height.

Linked devices keep their key, certificate and links (`devices.json`, `device-cert.der`, `device-key.der`) in the same folder on macOS, and in `%LOCALAPPDATA%\com.eliostruyf.linklane` on Windows. They belong to that computer: copied to another one, they are set aside and the new computer gets its own identity.

Use **Factory Reset** in preferences to restore all defaults. It also resets this computer's device name and port; linked devices stay linked.

## Built With

- [Tauri](https://tauri.app/) — Rust-based application framework
- [React](https://react.dev/) — UI library
- [Tailwind CSS](https://tailwindcss.com/) — Utility-first CSS
- [Vite](https://vite.dev/) — Frontend build tool
