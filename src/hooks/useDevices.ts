import { useState, useEffect, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DevicesView } from "../types";
import { useTauriEvent } from "./useTauriEvent";

/** This device and the others on the network; refreshes when they change. */
export function useDevices() {
  const [devices, setDevices] = useState<DevicesView | null>(null);

  const fetchDevices = useCallback(async () => {
    try {
      setDevices(await invoke<DevicesView>("get_devices"));
    } catch {
      // Linked devices didn't start (e.g. no network access): show none.
      setDevices(null);
    }
  }, []);

  useEffect(() => {
    fetchDevices();
  }, [fetchDevices]);

  useTauriEvent("devices-changed", fetchDevices);

  return { devices, refetch: fetchDevices };
}
