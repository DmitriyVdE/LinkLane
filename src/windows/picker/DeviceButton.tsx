import { forwardRef } from "react";
import type { DeviceView } from "../../types";

interface Props {
  device: DeviceView;
  focused: boolean;
  sending: boolean;
  onSend: (device: DeviceView) => void;
  /** "Send with port…": for a login whose callback isn't in the link. */
  onAskPorts: (device: DeviceView) => void;
}

/** A linked device in the picker: sends the link to its LinkLane. */
const DeviceButton = forwardRef<HTMLButtonElement, Props>(
  function DeviceButton({ device, focused, sending, onSend, onAskPorts }, ref) {
    const muted = focused ? "text-blue-100" : "text-gray-500 dark:text-gray-400";
    return (
      <div
        className={`group flex h-11 w-full items-center rounded-xl text-sm ${
          focused ? "bg-blue-500 text-white dark:bg-blue-700" : "hover:bg-black/10 dark:hover:bg-white/10"
        }`}
      >
        <button
          ref={ref}
          onClick={() => onSend(device)}
          className="flex h-full min-w-0 flex-1 items-center justify-between rounded-xl py-2 pl-3 pr-1 text-left focus:outline-none"
          type="button"
          tabIndex={focused ? 0 : -1}
          title={`Open on ${device.name}`}
        >
          <span className="flex min-w-0 items-center gap-3">
            <svg className="size-6 shrink-0 p-0.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} aria-hidden="true">
              <rect x="3" y="4.5" width="18" height="12" rx="1.5" />
              <path d="M8 20h8M12 16.5V20" strokeLinecap="round" />
            </svg>
            <span className="truncate">{device.name}</span>
          </span>
          <span className={`shrink-0 text-xs ${muted}`}>{sending ? "Sending…" : "→"}</span>
        </button>
        <button
          onClick={() => onAskPorts(device)}
          className={`mr-2 shrink-0 rounded-md px-1.5 py-0.5 text-xs ${muted} opacity-0 hover:bg-black/10 focus:opacity-100 group-hover:opacity-100 dark:hover:bg-white/10 ${
            focused ? "opacity-100" : ""
          }`}
          type="button"
          tabIndex={-1}
          title={`Send to ${device.name} with a port forwarded (a login whose callback isn't in the link)`}
          aria-label={`Send to ${device.name} with a port forwarded`}
        >
          :port
        </button>
      </div>
    );
  }
);

export default DeviceButton;
