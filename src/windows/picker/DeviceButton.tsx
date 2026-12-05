import { forwardRef } from "react";
import type { DeviceView } from "../../types";

interface Props {
  device: DeviceView;
  focused: boolean;
  sending: boolean;
  onSend: (device: DeviceView) => void;
}

/** A linked device in the picker: sends the link to its LinkLane. */
const DeviceButton = forwardRef<HTMLButtonElement, Props>(
  function DeviceButton({ device, focused, sending, onSend }, ref) {
    return (
      <button
        ref={ref}
        onClick={() => onSend(device)}
        className={`flex h-11 w-full items-center justify-between rounded-xl px-3 py-2 text-left text-sm focus:outline-none ${
          focused
            ? "bg-blue-500 text-white dark:bg-blue-700"
            : "hover:bg-black/10 dark:hover:bg-white/10"
        }`}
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
        <span className={`shrink-0 text-xs ${focused ? "text-blue-100" : "text-gray-500 dark:text-gray-400"}`}>
          {sending ? "Sending…" : "→"}
        </span>
      </button>
    );
  }
);

export default DeviceButton;
