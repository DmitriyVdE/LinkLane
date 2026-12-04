/** True on macOS. Shortcuts use Cmd there and Ctrl on Windows. */
export const isMac = navigator.userAgent.includes("Mac");

// Lets CSS tell the systems apart (`.windows ...`).
if (!isMac) {
  document.documentElement.classList.add("windows");
}
