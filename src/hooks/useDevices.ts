import { useState, useEffect, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DevicesView } from "../types";
import { useTauriEvent } from "./useTauriEvent";

/** This device and the others on the network; refreshes when they change. */
export function useDevices() {
  const [devices, setDevices] = useState<DevicesView | null>(null);
  // Why linked devices didn't start, if they didn't.
  const [problem, setProblem] = useState("");

  const fetchDevices = useCallback(async () => {
    try {
      setDevices(await invoke<DevicesView>("get_devices"));
      setProblem("");
    } catch (err) {
      setDevices(null);
      setProblem(String(err));
    }
  }, []);

  useEffect(() => {
    fetchDevices();
  }, [fetchDevices]);

  useTauriEvent("devices-changed", fetchDevices);

  return { devices, problem, refetch: fetchDevices };
}
