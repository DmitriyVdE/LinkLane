import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { lazy, Suspense, useCallback, useEffect, useState } from "react";
import GeneralTab from "./GeneralTab";
import DevicesTab, { type LinkCode } from "./DevicesTab";
import { useTauriEvent } from "../../hooks/useTauriEvent";

const AppsTab = lazy(() => import("./AppsTab"));
const AboutTab = lazy(() => import("./AboutTab"));

type Tab = "general" | "apps" | "devices" | "about";

const tabs: { id: Tab; label: string }[] = [
  { id: "general", label: "General" },
  { id: "apps", label: "Apps" },
  { id: "devices", label: "Devices" },
  { id: "about", label: "About" },
];

export default function PreferencesWindow() {
  const [activeTab, setActiveTab] = useState<Tab>("general");
  const [appsTabVisited, setAppsTabVisited] = useState(false);
  const [aboutTabVisited, setAboutTabVisited] = useState(false);
  const [updateCheckRequest, setUpdateCheckRequest] = useState(0);

  // "Check for Updates…" in the menu bar opens this window on the About tab
  // and starts a check there.
  const onCheckForUpdates = useCallback(() => {
    setActiveTab("about");
    setUpdateCheckRequest((n) => n + 1);
  }, []);
  useTauriEvent<null>("check-for-updates", onCheckForUpdates);

  // Another computer asked to link: show the code on the Devices tab (which
  // is open: linking is only allowed from there).
  const [incomingCode, setIncomingCode] = useState<LinkCode | null>(null);
  const onLinkCode = useCallback((code: LinkCode) => setIncomingCode(code), []);
  const onLinkCodeDone = useCallback(() => setIncomingCode(null), []);
  useTauriEvent<LinkCode>("device-link-code", onLinkCode);
  useTauriEvent<null>("device-link-code-done", onLinkCodeDone);

  // Linked devices only listen on the network while one is linked or the
  // Devices tab is open, so tell them when it opens and closes: switching
  // tabs, or hiding or showing this window.
  const [shown, setShown] = useState(false);
  const onShown = useCallback(() => setShown(true), []);
  useTauriEvent<null>("preferences-shown", onShown);
  useEffect(() => {
    const win = getCurrentWebviewWindow();
    // Set when this effect is cleaned up before the listener is in place,
    // which then removes it at once instead of leaking it.
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    win
      .isVisible()
      .then((visible) => {
        if (!cancelled) setShown(visible);
      })
      .catch(() => { });
    win
      .onFocusChanged(({ payload: focused }) => {
        if (focused) setShown(true);
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => { });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
  const devicesTabOpen = activeTab === "devices" && shown;
  useEffect(() => {
    invoke("set_devices_tab_open", { open: devicesTabOpen }).catch(() => { });
  }, [devicesTabOpen]);

  useEffect(() => {
    if (activeTab === "apps") {
      setAppsTabVisited(true);
    }

    if (activeTab === "about") {
      setAboutTabVisited(true);
    }
  }, [activeTab]);

  useEffect(() => {
    // Warm lazy chunks in the background so first tab switch feels instant.
    const preloadId = window.setTimeout(() => {
      void import("./AppsTab");
      void import("./AboutTab");
    }, 0);

    return () => {
      window.clearTimeout(preloadId);
    };
  }, []);

  useEffect(() => {
    const window = getCurrentWebviewWindow();
    let unlisten: (() => void) | undefined;

    window
      .onCloseRequested(async (event) => {
        event.preventDefault();
        setShown(false);
        await window.hide();
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => { });

    return () => {
      unlisten?.();
    };
  }, []);

  return (
    <div className="flex h-screen w-screen flex-col bg-white text-gray-800 dark:bg-gray-900 dark:text-gray-200">
      <div className="flex shrink-0 gap-1 border-b border-gray-200 px-4 pt-8 dark:border-gray-700">
        {tabs.map((tab) => (
          <button
            key={tab.id}
            onClick={() => setActiveTab(tab.id)}
            className={`rounded-t-lg px-4 py-2 text-sm font-medium transition-colors ${activeTab === tab.id
                ? "border-b-2 border-blue-500 text-blue-600 dark:text-blue-400"
                : "text-gray-500 hover:text-gray-700 dark:text-gray-400 dark:hover:text-gray-200"
              }`}
            type="button"
          >
            {tab.label}
          </button>
        ))}
      </div>

      <div className="flex-1 overflow-auto p-6">
        <div className={activeTab === "general" ? "block" : "hidden"}>
          <GeneralTab visible={activeTab === "general" && shown} />
        </div>

        {appsTabVisited && (
          <div className={activeTab === "apps" ? "block" : "hidden"}>
            <Suspense fallback={<div className="text-sm text-gray-500">Loading apps...</div>}>
              <AppsTab />
            </Suspense>
          </div>
        )}

        <div className={activeTab === "devices" ? "block" : "hidden"}>
          <DevicesTab incomingCode={incomingCode} visible={devicesTabOpen} />
        </div>

        {aboutTabVisited && (
          <div className={activeTab === "about" ? "block" : "hidden"}>
            <Suspense fallback={<div className="text-sm text-gray-500">Loading about...</div>}>
              <AboutTab checkRequest={updateCheckRequest} />
            </Suspense>
          </div>
        )}
      </div>
    </div>
  );
}
