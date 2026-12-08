import { useSyncExternalStore } from "react";

function subscribeOnline(onChange: () => void): () => void {
  window.addEventListener("offline", onChange);
  window.addEventListener("online", onChange);
  return () => {
    window.removeEventListener("offline", onChange);
    window.removeEventListener("online", onChange);
  };
}

const isOffline = () => !navigator.onLine;
// No browser to ask (tests, prerender): assume online.
const isOfflineOnServer = () => false;

/**
 * WEFT-573: non-blocking offline banner when the app is running from the
 * service-worker cached shell (or the browser reports `navigator.onLine === false`).
 */
export function OfflineBanner() {
  // useSyncExternalStore re-reads `navigator.onLine` after subscribing, so an
  // event that fired before the listeners attached is not missed.
  const offline = useSyncExternalStore(subscribeOnline, isOffline, isOfflineOnServer);

  if (!offline) return null;

  return (
    <div
      role="status"
      aria-live="polite"
      className="border-b border-amber-300 bg-amber-50 px-4 py-2 text-center text-sm text-amber-900 dark:border-amber-700 dark:bg-amber-950/60 dark:text-amber-100"
    >
      You are offline. Real-time data and write actions (Send, Save, Run) are
      unavailable until you reconnect. Showing the cached app shell.
    </div>
  );
}
