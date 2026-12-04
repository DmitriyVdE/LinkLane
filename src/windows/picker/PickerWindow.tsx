import { useState, useCallback, useRef, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useTauriEvent } from "../../hooks/useTauriEvent";
import { useApps } from "../../hooks/useApps";
import { useDevices } from "../../hooks/useDevices";
import type { DeviceView } from "../../types";
import AppButton from "./AppButton";
import DeviceButton from "./DeviceButton";
import UrlBar from "./UrlBar";
import { useKeyboardNav } from "./useKeyboardNav";
import { useHideOnBlur } from "./useHideOnBlur";
import { isMac } from "../../platform";

export default function PickerWindow() {
  const [url, setUrl] = useState("");
  const [noUrlMessage, setNoUrlMessage] = useState("");
  const [isResized, setIsResized] = useState(false);
  const { apps, loading, refetch } = useApps();
  const visibleApps = apps.filter((app) => !app.is_hidden);
  const [focusedIndex, setFocusedIndex] = useState(0);
  const buttonRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const { devices } = useDevices();
  const onlineDevices = devices?.linked.filter((d) => d.online) ?? [];
  const itemCount = visibleApps.length + onlineDevices.length;
  const [sendingTo, setSendingTo] = useState<string | null>(null);
  // Counts the links shown, so a send that finishes after the next link
  // came in doesn't hide that picker or show its error over it.
  const shownLink = useRef(0);

  // Sends the link to a linked device, whose own picker then opens.
  const sendToDevice = useCallback(
    async (device: DeviceView) => {
      if (!url || sendingTo) return;
      const link = shownLink.current;
      setSendingTo(device.id);
      try {
        await invoke("send_to_device", { id: device.id, url });
        if (shownLink.current === link) await getCurrentWebviewWindow().hide();
      } catch (err) {
        if (shownLink.current === link) {
          setNoUrlMessage(`Couldn't open it on ${device.name}. ${err}`);
          setTimeout(() => {
            if (shownLink.current === link) setNoUrlMessage("");
          }, 3000);
        }
      } finally {
        // A new link may have come in and started its own send meanwhile.
        if (shownLink.current === link) setSendingTo(null);
      }
    },
    [url, sendingTo],
  );

  const handleUrlOpened = useCallback((payload: string) => {
    shownLink.current++;
    // A send for the previous link mustn't block this one.
    setSendingTo(null);
    setUrl(payload);
    setNoUrlMessage("");
    setFocusedIndex(0);
    refetch();
  }, [refetch]);

  const handleNoUrl = useCallback(() => {
    setNoUrlMessage("No URL to restore. Open a link first.");
    setTimeout(() => {
      setNoUrlMessage("");
      getCurrentWebviewWindow().hide();
    }, 2000);
  }, []);

  const handleInvalidCopiedUrl = useCallback(() => {
    setNoUrlMessage("Clipboard does not contain a valid URL.");
    setTimeout(() => {
      setNoUrlMessage("");
      getCurrentWebviewWindow().hide();
    }, 2000);
  }, []);

  // On a cold start the link that launched LinkLane arrives before this
  // window listens for `url-opened`, so ask for it once on load. A link that
  // arrives by event in the meantime is newer, so it wins.
  useEffect(() => {
    invoke<string>("get_current_url")
      .then((current) => {
        if (current) {
          setUrl((prev) => prev || current);
        }
      })
      .catch((err) => console.error("Failed to get the current URL:", err));
  }, []);

  useTauriEvent<string>("url-opened", handleUrlOpened);
  useTauriEvent("no-url-to-restore", handleNoUrl);
  useTauriEvent("invalid-copied-url", handleInvalidCopiedUrl);
  useKeyboardNav({
    apps: visibleApps,
    devices: onlineDevices,
    onSendToDevice: sendToDevice,
    url,
    focusedIndex,
    setFocusedIndex,
    buttonRefs,
  });
  useHideOnBlur();

  // Fit the window to the list and URL bar. Measured rather than estimated:
  // on Windows the window frame is drawn around the whole window, so any
  // space below the content shows as an empty band.
  const contentRef = useRef<HTMLDivElement | null>(null);
  const showContent = isResized && !loading && !noUrlMessage;

  useEffect(() => {
    if (loading) {
      setIsResized(false); // Reset when loading new data
      return;
    }

    let lastHeight = 0;
    const resize = async (height: number) => {
      // 0 while the list is being replaced: not a real size.
      if (height <= 0) return;
      // Ensure minimum height of 120px (as set in tauri.conf.json)
      const windowHeight = Math.max(Math.ceil(height), 120);
      if (windowHeight !== lastHeight) {
        lastHeight = windowHeight;
        try {
          // Rust sets the size and keeps the picker centered where it put it.
          await invoke("resize_picker", { height: windowHeight });
        } catch (error) {
          console.warn("Failed to resize window:", error);
        }
      }
      setIsResized(true); // Still allow content to show even if resize fails
    };

    const content = contentRef.current;
    if (!content) {
      // First pass after loading: render the content so it can be measured.
      setIsResized(true);
      return;
    }

    const observer = new ResizeObserver(() => resize(content.offsetHeight));
    observer.observe(content);
    return () => observer.disconnect();
  }, [loading, isResized, noUrlMessage]);

  // The list is rebuilt for every link while it is hidden, so focus and
  // scroll to the selected browser once it shows.
  useEffect(() => {
    if (!showContent) return;
    const button = buttonRefs.current[focusedIndex];
    button?.focus({ preventScroll: true });
    button?.scrollIntoView({ block: "nearest" });
    // Only when the list (re)appears; useKeyboardNav handles arrow keys.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showContent]);

  useEffect(() => {
    if (focusedIndex >= itemCount) {
      setFocusedIndex(Math.max(itemCount - 1, 0));
    }
  }, [focusedIndex, itemCount]);

  // Re-fetch apps whenever the picker window gains focus
  useEffect(() => {
    const win = getCurrentWebviewWindow();
    let unlisten: (() => void) | undefined;

    win.onFocusChanged(({ payload: focused }) => {
      if (focused) {
        refetch();
      }
    }).then((fn) => {
      unlisten = fn;
    });

    return () => {
      unlisten?.();
    };
  }, [refetch]);

  return (
    <div
      className={`flex w-screen select-none flex-col bg-white/80 dark:bg-gray-900/95 dark:text-white min-h-full ${
        isMac ? "rounded-xl" : "rounded-lg"
      }`}
    >
      {!isResized || loading ? (
        <div className="flex flex-1 items-center justify-center">
          <div className="size-6 animate-spin rounded-full border-2 border-blue-500 border-t-transparent" />
        </div>
      ) : noUrlMessage ? (
        <div className="flex flex-1 items-center justify-center px-4">
          <p className="text-center text-sm text-gray-500 dark:text-gray-400">
            {noUrlMessage}
          </p>
        </div>
      ) : null}

      {/* Rendered (invisible) while the window is resized, so it can be measured. */}
      {!loading && !noUrlMessage && (
        <div ref={contentRef} className={showContent ? "" : "invisible absolute inset-x-0 top-0"}>
          <div
            className="picker-list px-2 pt-3 pb-1"
            style={{
              maxHeight: itemCount > 5 ? "236px" : "none", // 5 * 44px + padding
              overflowY: itemCount > 5 ? "auto" : "visible",
            }}
          >
            {visibleApps.length > 0 ? (
              visibleApps.map((app, index) => (
                <AppButton
                  key={app.name}
                  app={app}
                  url={url}
                  index={index}
                  focused={index === focusedIndex}
                  ref={(el) => {
                    buttonRefs.current[index] = el;
                  }}
                />
              ))
            ) : (
              <p className="px-2 py-3 text-center text-sm text-gray-500 dark:text-gray-400">
                No visible browsers. Unhide one in Preferences.
              </p>
            )}

            {onlineDevices.length > 0 && (
              <>
                <div className="mx-3 my-1 border-t border-black/10 dark:border-white/10" />
                {onlineDevices.map((device, i) => {
                  const index = visibleApps.length + i;
                  return (
                    <DeviceButton
                      key={device.id}
                      device={device}
                      focused={index === focusedIndex}
                      sending={sendingTo === device.id}
                      onSend={sendToDevice}
                      ref={(el) => {
                        buttonRefs.current[index] = el;
                      }}
                    />
                  );
                })}
              </>
            )}
          </div>

          <UrlBar url={url} />
        </div>
      )}
    </div>
  );
}
