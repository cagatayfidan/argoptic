import { useEffect, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";

/** architecture-notes.md 4.4's `{type, requestId, payload}` shape, specialized
 * to the one request type a plugin iframe can send today. */
interface CallWasmMessage {
  type: "call_wasm";
  requestId: string;
  fn: string;
  args?: unknown;
}

function isCallWasmMessage(data: unknown): data is CallWasmMessage {
  if (typeof data !== "object" || data === null) return false;
  const candidate = data as Record<string, unknown>;
  return (
    candidate.type === "call_wasm" &&
    typeof candidate.requestId === "string" &&
    typeof candidate.fn === "string"
  );
}

/**
 * Host-side half of the postMessage bridge (architecture-notes.md 4.4/4.5):
 * listens for `{type: "call_wasm", fn, requestId, args}` from exactly one
 * plugin's sandboxed iframe, matches `requestId`, and forwards the call to
 * the main process via the `call_plugin_function` Tauri command — the
 * iframe itself never reaches `invoke()`, or any other Tauri/axum entry
 * point, directly. Once the backend responds it posts `{requestId, result}`
 * (or `{requestId, error}`) back to that same iframe.
 */
export function usePluginBridge(
  pluginId: string,
  iframeRef: RefObject<HTMLIFrameElement | null>
) {
  useEffect(() => {
    function handleMessage(event: MessageEvent) {
      const frame = iframeRef.current;
      if (!frame || event.source !== frame.contentWindow) return;
      if (!isCallWasmMessage(event.data)) return;

      const { requestId, fn, args } = event.data;
      invoke<unknown>("call_plugin_function", {
        pluginId,
        function: fn,
        args: args ?? null,
      })
        .then((result) => {
          frame.contentWindow?.postMessage({ requestId, result }, "*");
        })
        .catch((error: unknown) => {
          frame.contentWindow?.postMessage({ requestId, error: String(error) }, "*");
        });
    }

    window.addEventListener("message", handleMessage);
    return () => window.removeEventListener("message", handleMessage);
  }, [pluginId, iframeRef]);
}
