import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { useDevices } from "../../hooks/useDevices";
import { isMac } from "../../platform";
import type { DeviceView } from "../../types";

/** A code this computer shows because another one asked to link. */
export interface LinkCode {
  from: string;
  code: string;
}

const button =
  "rounded-md px-3 py-1.5 text-sm font-medium disabled:opacity-50";
const primary = `${button} bg-blue-500 text-white hover:bg-blue-600 active:bg-blue-700`;
const secondary = `${button} bg-gray-100 hover:bg-gray-200 dark:bg-gray-700 dark:hover:bg-gray-600`;
const danger = `${button} bg-red-50 text-red-600 hover:bg-red-100 dark:bg-red-900/30 dark:text-red-400 dark:hover:bg-red-900/50`;

export default function DevicesTab({ incomingCode, visible }: { incomingCode: LinkCode | null; visible: boolean }) {
  const { devices, problem } = useDevices();
  const [name, setName] = useState("");
  const [port, setPort] = useState("");
  const [portError, setPortError] = useState("");
  // A link this computer is making: asking the other one, then waiting for
  // the code it shows.
  const [linking, setLinking] = useState<{ device: DeviceView; stage: "asking" | "code" } | null>(null);
  const attempt = useRef(0);
  // Asked inline: `window.confirm()` returns false without asking in macOS'
  // web view, so Unlink would never run there.
  const [confirmUnlink, setConfirmUnlink] = useState<string | null>(null);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const codePanel = useRef<HTMLDivElement>(null);
  // "Copied" after Copy, until the next code.
  const [copied, setCopied] = useState(false);
  useEffect(() => setCopied(false), [incomingCode]);

  // The code shows at the top, maybe scrolled out of view (Link is lower down).
  useEffect(() => {
    if (incomingCode) codePanel.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [incomingCode]);

  // A confirm left open isn't still asked when the tab comes back.
  useEffect(() => {
    if (!visible) setConfirmUnlink(null);
  }, [visible]);

  useEffect(() => {
    if (devices) setName(devices.name);
  }, [devices?.name]);

  useEffect(() => {
    if (devices) setPort(String(devices.port));
  }, [devices?.port]);

  if (!devices) {
    return (
      <p className="text-sm text-gray-500 dark:text-gray-400">
        {problem || "Linked devices aren't available."}
      </p>
    );
  }

  const saveName = () => {
    if (name.trim() !== devices.name) {
      invoke("set_device_name", { name }).catch((err) => setError(String(err)));
    }
  };

  const savePort = async () => {
    setPortError("");
    const value = port.trim() === "" ? null : Number(port);
    if (value !== null && (!Number.isInteger(value) || value < 1024 || value > 65535)) {
      setPortError("Pick a port from 1024 to 65535.");
      return;
    }
    if (value === devices.port) return;
    try {
      await invoke("set_device_port", { port: value });
    } catch (err) {
      setPortError(String(err));
    }
  };

  const startLink = async (device: DeviceView) => {
    const thisAttempt = ++attempt.current;
    setError("");
    setCode("");
    setLinking({ device, stage: "asking" });
    try {
      await invoke("start_device_link", { id: device.id });
      if (attempt.current === thisAttempt) setLinking({ device, stage: "code" });
    } catch (err) {
      if (attempt.current === thisAttempt) {
        setError(String(err));
        setLinking(null);
      }
    }
  };

  const finishLink = async () => {
    if (!linking) return;
    setError("");
    setBusy(true);
    try {
      await invoke("finish_device_link", { code });
    } catch (err) {
      setError(String(err));
    } finally {
      setLinking(null);
      setBusy(false);
    }
  };

  const setAllowLinking = async (on: boolean) => {
    setError("");
    await invoke("allow_device_linking", { on }).catch((err) => setError(String(err)));
  };

  const cancelIncoming = () => {
    invoke("cancel_incoming_device_link").catch(() => {});
  };

  const cancelLink = async () => {
    attempt.current++;
    setLinking(null);
    await invoke("cancel_device_link").catch(() => {});
  };

  const unlink = async (device: DeviceView) => {
    setConfirmUnlink(null);
    await invoke("unlink_device", { id: device.id }).catch((err) => setError(String(err)));
  };

  return (
    <div className="divide-y divide-gray-200 dark:divide-gray-700">
      {incomingCode && (
        <div ref={codePanel} className="mb-4 rounded-lg bg-blue-50 p-4 dark:bg-blue-900/30">
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0">
              <p className="break-words text-sm font-medium">{incomingCode.from} wants to link with this computer.</p>
              <p className="mt-1 text-xs text-gray-600 dark:text-gray-300">Enter this code on {incomingCode.from}:</p>
            </div>
            <button onClick={cancelIncoming} className={secondary} type="button">
              Cancel
            </button>
          </div>
          <div className="mt-2 flex items-center gap-3">
            <p className="font-mono text-3xl tracking-widest">
              {incomingCode.code.slice(0, 3)} {incomingCode.code.slice(3)}
            </p>
            <button
              onClick={async () => {
                // Writes any text, not only links.
                const ok = await invoke<boolean>("copy_url_to_clipboard", { url: incomingCode.code }).catch(() => false);
                setCopied(ok);
              }}
              className={secondary}
              type="button"
              title="For pasting on the other computer, through a shared clipboard or a remote session"
            >
              {copied ? "Copied" : "Copy"}
            </button>
          </div>
          <p className="mt-2 text-xs text-gray-500 dark:text-gray-400">
            Didn't ask for this? Click Cancel, which also turns Allow linking off. The code stops working after 2 minutes.
          </p>
        </div>
      )}

      {/* This device */}
      <div className="flex items-center justify-between py-4">
        <div>
          <p className="text-sm font-medium">This computer</p>
          <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">The name other devices see.</p>
        </div>
        <input
          value={name}
          onChange={(e) => setName(e.target.value)}
          onBlur={saveName}
          maxLength={64}
          onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
          className="ml-6 w-56 rounded-md border border-gray-300 bg-white px-2 py-1 text-sm dark:border-gray-600 dark:bg-gray-800"
        />
      </div>

      {/* Port */}
      <div className="flex items-start justify-between py-4">
        <div>
          <p className="text-sm font-medium">Port</p>
          <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
            Where this computer listens for linked devices. Others find it on its own, so it only matters for a
            firewall rule. Empty: 47821.
          </p>
          {devices.listening_port !== null && devices.listening_port !== devices.port && (
            <p className="mt-1 text-xs text-amber-600 dark:text-amber-400">
              Port {devices.port} is in use by another app, so LinkLane uses {devices.listening_port}.
            </p>
          )}
          {devices.listen_problem && (
            <p className="mt-1 text-xs text-red-600 dark:text-red-400">{devices.listen_problem}</p>
          )}
          {portError && <p className="mt-1 text-xs text-red-600 dark:text-red-400">{portError}</p>}
        </div>
        <input
          value={port}
          onChange={(e) => setPort(e.target.value.replace(/\D/g, "").slice(0, 5))}
          onBlur={savePort}
          onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
          inputMode="numeric"
          placeholder="47821"
          className="ml-6 w-24 shrink-0 rounded-md border border-gray-300 bg-white px-2 py-1 font-mono text-sm dark:border-gray-600 dark:bg-gray-800"
        />
      </div>

      {/* Allow linking */}
      <div className="flex items-start justify-between py-4">
        <div>
          <p className="text-sm font-medium">Allow linking</p>
          <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
            Lets another computer ask to link with this one. Turns off after 2 minutes, after a link, and when you
            leave this tab.
          </p>
          {devices.linking_locked && (
            <p className="mt-1 text-xs text-red-600 dark:text-red-400">
              Turned off after 3 failed tries. Turn it on again to let a computer try again.
            </p>
          )}
        </div>
        <button
          onClick={() => setAllowLinking(!devices.allow_linking)}
          role="switch"
          aria-checked={devices.allow_linking}
          aria-label="Allow linking"
          className={`relative ml-6 mt-0.5 inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors ${
            devices.allow_linking ? "bg-blue-500" : "bg-gray-300 dark:bg-gray-600"
          }`}
          type="button"
        >
          <span
            className={`inline-block size-5 rounded-full bg-white shadow transition-transform ${
              devices.allow_linking ? "translate-x-5.5" : "translate-x-0.5"
            }`}
          />
        </button>
      </div>

      {/* Linked */}
      <div className="py-4">
        <p className="text-sm font-medium">Linked devices</p>
        <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
          Online ones show in the picker under your browsers. Picking one opens the link there.
        </p>
        {devices.linked.length === 0 ? (
          <p className="mt-3 text-sm text-gray-500 dark:text-gray-400">None yet. Link one below.</p>
        ) : (
          <ul className="mt-3 space-y-2">
            {devices.linked.map((device) => (
              <li key={device.id}>
                <div className="flex items-center justify-between gap-2">
                  <span className="flex min-w-0 items-center gap-2 text-sm">
                    <span
                      className={`size-2 shrink-0 rounded-full ${device.online ? "bg-green-500" : "bg-gray-300 dark:bg-gray-600"}`}
                      title={device.online ? "Online" : "Not found on this network"}
                    />
                    <span className="truncate">{device.name}</span>
                    {!device.online && <span className="text-xs text-gray-500 dark:text-gray-400">offline</span>}
                  </span>
                  {confirmUnlink === device.id ? (
                    <span className="flex shrink-0 gap-2">
                      <button onClick={() => unlink(device)} className={danger} type="button">
                        Unlink
                      </button>
                      <button onClick={() => setConfirmUnlink(null)} className={secondary} type="button">
                        Keep
                      </button>
                    </span>
                  ) : (
                    <button onClick={() => setConfirmUnlink(device.id)} className={secondary} type="button">
                      Unlink
                    </button>
                  )}
                </div>
                {confirmUnlink === device.id && (
                  <p className="mt-1 text-xs text-gray-500 dark:text-gray-400">
                    Links can't be sent between this computer and {device.name} anymore.{" "}
                    {device.online
                      ? `${device.name} is told now.`
                      : `${device.name} is offline, so it's told when it's back on this network. This computer keeps trying for 30 days.`}
                  </p>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>

      {/* Forwarded ports */}
      {devices.forwards.length > 0 && (
        <div className="py-4">
          <p className="text-sm font-medium">Forwarded ports</p>
          <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
            From links to localhost sent between devices. A login's port closes after it's used or after 10 minutes, a
            dev server's after an hour without use.
          </p>
          <ul className="mt-3 space-y-2">
            {devices.forwards.map((forward) => (
              <li key={forward.key} className="flex items-center justify-between gap-2">
                <span className="min-w-0 break-words text-sm">
                  {forward.listening
                    ? `localhost:${forward.port} here goes to ${forward.device}`
                    : `${forward.device} uses localhost:${forward.port} on this computer`}
                </span>
                <button
                  onClick={() => invoke("stop_forward", { key: forward.key }).catch(() => {})}
                  className={secondary}
                  type="button"
                >
                  Stop
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}

      {/* Nearby */}
      <div className="py-4">
        <p className="text-sm font-medium">On this network</p>
        <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
          Other computers running LinkLane. On the other computer, open Devices and turn on Allow linking. Then click
          Link here and type the code it shows.
        </p>
        {/* Not inside the device's row: it stays when the device drops off the list. */}
        {linking && (
          <div className="mt-3 rounded-lg bg-gray-50 p-3 dark:bg-gray-800">
            {linking.stage === "asking" ? (
              <div className="flex items-center justify-between gap-2">
                <p className="min-w-0 break-words text-sm">Asking {linking.device.name}…</p>
                <button onClick={cancelLink} className={secondary} type="button">
                  Cancel
                </button>
              </div>
            ) : (
              <>
                <p className="break-words text-sm">Type the code {linking.device.name} shows:</p>
                <div className="mt-2 flex items-center gap-2">
                  <input
                    autoFocus
                    value={code}
                    onChange={(e) => setCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                    onKeyDown={(e) => e.key === "Enter" && code.length === 6 && finishLink()}
                    placeholder="6 digits"
                    inputMode="numeric"
                    className="w-40 rounded-md border border-gray-300 bg-white px-2 py-1 font-mono text-sm dark:border-gray-600 dark:bg-gray-900"
                  />
                  <button onClick={finishLink} disabled={busy || code.length !== 6} className={primary} type="button">
                    Link
                  </button>
                  <button onClick={cancelLink} disabled={busy} className={secondary} type="button">
                    Cancel
                  </button>
                </div>
              </>
            )}
          </div>
        )}
        {devices.nearby.length === 0 ? (
          <p className="mt-3 text-xs text-gray-500 dark:text-gray-400">
            None found. The other computer shows up while LinkLane runs on it with Devices open, on the same network.
            {" "}With a VPN on, allow local network access in the VPN app (for NordVPN: “Allow LAN discovery”).
            {isMac
              ? " Check that LinkLane may use the local network: System Settings › Privacy & Security › Local Network › LinkLane."
              : " Check that Windows Firewall lets LinkLane in on this network: Windows Security › Firewall & network protection › Allow an app through firewall › LinkLane (Private or Public, whichever this network is)."}
          </p>
        ) : (
          <ul className="mt-3 space-y-2">
            {devices.nearby.map((device) => (
              <li key={device.id} className="flex items-center justify-between">
                <span className="text-sm">{device.name}</span>
                <button
                  onClick={() => startLink(device)}
                  disabled={busy || linking !== null}
                  className={primary}
                  type="button"
                >
                  Link
                </button>
              </li>
            ))}
          </ul>
        )}
        {error && <p className="mt-3 text-xs text-red-600 dark:text-red-400">{error}</p>}
      </div>
    </div>
  );
}
