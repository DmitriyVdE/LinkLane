import { useEffect, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import type { DeviceView, InstalledApp } from "../../types";
import { isMac } from "../../platform";

interface UseKeyboardNavOptions {
  apps: InstalledApp[];
  /** Linked devices listed after the browsers. */
  devices: DeviceView[];
  onSendToDevice: (device: DeviceView) => void;
  url: string;
  focusedIndex: number;
  setFocusedIndex: (index: number | ((prev: number) => number)) => void;
  buttonRefs: React.MutableRefObject<(HTMLButtonElement | null)[]>;
}

export function useKeyboardNav({
  apps,
  devices,
  onSendToDevice,
  url,
  focusedIndex,
  setFocusedIndex,
  buttonRefs,
}: UseKeyboardNavOptions) {
  const handleKeyDown = useCallback(
    async (e: KeyboardEvent) => {
      // Typing in a field (the ports for a device): not a hotkey.
      if (e.target instanceof HTMLInputElement) return;
      const { key, metaKey, ctrlKey, altKey, shiftKey } = e;
      const commandKey = isMac ? metaKey : ctrlKey;

      // Escape → hide picker
      if (key === "Escape") {
        e.preventDefault();
        const win = getCurrentWebviewWindow();
        await win.hide();
        return;
      }

      // Cmd+C (Ctrl+C on Windows) → copy URL
      if (commandKey && key === "c") {
        e.preventDefault();
        if (url) {
          await invoke("copy_url_to_clipboard", { url });
          const win = getCurrentWebviewWindow();
          await win.hide();
        }
        return;
      }

      // Arrow navigation
      if (key === "ArrowDown") {
        e.preventDefault();
        setFocusedIndex((prev) => Math.min(prev + 1, apps.length + devices.length - 1));
        return;
      }

      if (key === "ArrowUp") {
        e.preventDefault();
        setFocusedIndex((prev) => Math.max(prev - 1, 0));
        return;
      }

      // Enter on a device → send the link there
      const device = devices[focusedIndex - apps.length];
      if (key === "Enter" && !apps[focusedIndex] && device) {
        e.preventDefault();
        if (url) onSendToDevice(device);
        return;
      }

      // Enter → launch focused app
      if (key === "Enter" && apps[focusedIndex]) {
        e.preventDefault();
        if (!url) return;
        await invoke("launch_browser", {
          appName: apps[focusedIndex].name,
          profile: apps[focusedIndex].profile,
          url,
          isPrivate: shiftKey,
          isBackground: altKey,
        });
        const win = getCurrentWebviewWindow();
        await win.hide();
        return;
      }

      // Single-key hotkey (no modifier except alt/shift for launch options)
      if (!commandKey && key.length === 1) {
        const matchedApp = apps.find(
          (app) => app.hotkey?.toLowerCase() === key.toLowerCase()
        );
        if (matchedApp) {
          e.preventDefault();
          if (!url) return;
          await invoke("launch_browser", {
            appName: matchedApp.name,
            profile: matchedApp.profile,
            url,
            isPrivate: shiftKey,
            isBackground: altKey,
          });
          const win = getCurrentWebviewWindow();
          await win.hide();
        }
      }
    },
    [apps, devices, onSendToDevice, url, focusedIndex, setFocusedIndex]
  );

  // Attach global keydown listener
  useEffect(() => {
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [handleKeyDown]);

  // Keep focused button scrolled into view
  useEffect(() => {
    buttonRefs.current[focusedIndex]?.focus();
    buttonRefs.current[focusedIndex]?.scrollIntoView({ block: "nearest" });
  }, [focusedIndex, buttonRefs]);
}
