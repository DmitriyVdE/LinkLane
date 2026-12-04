import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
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

export default function DevicesTab({ incomingCode }: { incomingCode: LinkCode | null }) {
  const { devices } = useDevices();
  const [name, setName] = useState("");
  const [linking, setLinking] = useState<DeviceView | null>(null);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (devices) setName(devices.name);
  }, [devices?.name]);

  if (!devices) {
    return (
      <p className="text-sm text-gray-500 dark:text-gray-400">
        Linked devices aren't available. Check that LinkLane may use the network.
      </p>
    );
  }

  const saveName = () => {
    if (name.trim() !== devices.name) {
      invoke("set_device_name", { name }).catch(() => {});
    }
  };

  const startLink = async (device: DeviceView) => {
    setError("");
    setBusy(true);
    try {
      await invoke("start_device_link", { id: device.id });
      setLinking(device);
      setCode("");
    } catch (err) {
      setError(`Couldn't reach ${device.name}. ${err}`);
    } finally {
      setBusy(false);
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

  const cancelLink = async () => {
    setLinking(null);
    await invoke("cancel_device_link").catch(() => {});
  };

  const unlink = async (device: DeviceView) => {
    if (confirm(`Unlink ${device.name}? Links can't be sent between the two anymore.`)) {
      await invoke("unlink_device", { id: device.id }).catch(() => {});
    }
  };

  return (
    <div className="divide-y divide-gray-200 dark:divide-gray-700">
      {incomingCode && (
        <div className="mb-4 rounded-lg bg-blue-50 p-4 dark:bg-blue-900/30">
          <p className="text-sm font-medium">{incomingCode.from} wants to link with this computer.</p>
          <p className="mt-1 text-xs text-gray-600 dark:text-gray-300">Enter this code on {incomingCode.from}:</p>
          <p className="mt-2 font-mono text-3xl tracking-widest">
            {incomingCode.code.slice(0, 3)} {incomingCode.code.slice(3)}
          </p>
          <p className="mt-2 text-xs text-gray-500 dark:text-gray-400">
            Didn't ask for this? Ignore it. The code stops working after 2 minutes.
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
          onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
          className="ml-6 w-56 rounded-md border border-gray-300 bg-white px-2 py-1 text-sm dark:border-gray-600 dark:bg-gray-800"
        />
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
              <li key={device.id} className="flex items-center justify-between">
                <span className="flex items-center gap-2 text-sm">
                  <span
                    className={`size-2 rounded-full ${device.online ? "bg-green-500" : "bg-gray-300 dark:bg-gray-600"}`}
                    title={device.online ? "Online" : "Not found on this network"}
                  />
                  {device.name}
                  {!device.online && <span className="text-xs text-gray-500 dark:text-gray-400">offline</span>}
                </span>
                <button onClick={() => unlink(device)} className={secondary} type="button">
                  Unlink
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>

      {/* Nearby */}
      <div className="py-4">
        <p className="text-sm font-medium">On this network</p>
        <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
          Other computers running LinkLane. Link one, then type the code it shows.
        </p>
        {devices.nearby.length === 0 ? (
          <p className="mt-3 text-xs text-gray-500 dark:text-gray-400">
            None found. Both computers need LinkLane running on the same network.
            {" "}With a VPN on, allow local network access in the VPN app (for NordVPN: “Allow LAN discovery”).
            {!isMac && " On Windows, the network has to be set to Private."}
          </p>
        ) : (
          <ul className="mt-3 space-y-2">
            {devices.nearby.map((device) => (
              <li key={device.id}>
                <div className="flex items-center justify-between">
                  <span className="text-sm">{device.name}</span>
                  {linking?.id !== device.id && (
                    <button
                      onClick={() => startLink(device)}
                      disabled={busy || linking !== null}
                      className={primary}
                      type="button"
                    >
                      Link
                    </button>
                  )}
                </div>
                {linking?.id === device.id && (
                  <div className="mt-2 flex items-center gap-2">
                    <input
                      autoFocus
                      value={code}
                      onChange={(e) => setCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                      onKeyDown={(e) => e.key === "Enter" && code.length === 6 && finishLink()}
                      placeholder={`Code shown on ${device.name}`}
                      inputMode="numeric"
                      className="w-56 rounded-md border border-gray-300 bg-white px-2 py-1 font-mono text-sm dark:border-gray-600 dark:bg-gray-800"
                    />
                    <button onClick={finishLink} disabled={busy || code.length !== 6} className={primary} type="button">
                      Link
                    </button>
                    <button onClick={cancelLink} disabled={busy} className={secondary} type="button">
                      Cancel
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
        {error && <p className="mt-3 text-xs text-red-600 dark:text-red-400">{error}</p>}
      </div>
    </div>
  );
}
