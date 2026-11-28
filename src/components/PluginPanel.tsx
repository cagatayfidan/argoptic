import { useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardHeader,
  CardTitle,
  CardDescription,
  CardContent,
  CardFooter,
} from "@/components/ui/card";
import { usePluginBridge } from "@/hooks/usePluginBridge";

interface PluginPanelProps {
  pluginId: string;
  manifestPath: string;
}

/**
 * Stand-in for the real plugin UI route (architecture-notes.md 4.4:
 * `http://127.0.0.1:<port>/plugins/<id>/`, served by axum from the
 * version's `ui/` directory). axum doesn't serve plugin `ui/` bundles yet —
 * out of scope for issue #44 (host-side React shell only) — so this inlines
 * the equivalent sandboxed document as a `data:` URL instead. The
 * `sandbox="allow-scripts"` iframe below and the postMessage contract are
 * identical to the real thing; only the `src` origin differs. Once axum
 * gains that route, swapping `src` to the real URL is the only change
 * needed here.
 */
const PLUGIN_UI_HTML = `<!doctype html>
<html>
  <body style="font-family: sans-serif; margin: 0; padding: 12px;">
    <button id="call">Call count_vowels("Argoptic plugin panel")</button>
    <pre id="result" style="white-space: pre-wrap;"></pre>
    <script>
      document.getElementById('call').addEventListener('click', function () {
        var requestId = Math.random().toString(36).slice(2);
        document.getElementById('result').textContent = 'calling...';
        window.addEventListener('message', function onMessage(event) {
          if (!event.data || event.data.requestId !== requestId) return;
          window.removeEventListener('message', onMessage);
          var payload = 'result' in event.data ? event.data.result : event.data.error;
          document.getElementById('result').textContent = JSON.stringify(payload);
        });
        window.parent.postMessage(
          { type: 'call_wasm', requestId: requestId, fn: 'count_vowels', args: 'Argoptic plugin panel' },
          '*'
        );
      });
    </script>
  </body>
</html>`;

/**
 * Renders one activated plugin's UI in a sandboxed iframe and wires up the
 * host-side postMessage bridge (`usePluginBridge`) for it. Activation itself
 * (`activate_plugin`) and the per-call bridge (`call_plugin_function`) are
 * separate Tauri commands — this component is just the React-side glue
 * between the two, plus the iframe boundary architecture-notes.md 4.4
 * requires (`allow-scripts`, no `allow-same-origin`).
 */
export function PluginPanel({ pluginId, manifestPath }: PluginPanelProps) {
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const [status, setStatus] = useState("inactive");

  usePluginBridge(pluginId, iframeRef);

  async function handleActivate() {
    setStatus("activating...");
    try {
      await invoke("activate_plugin", { manifestPath });
      setStatus("active");
    } catch (error) {
      setStatus(`activation failed: ${String(error)}`);
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>{pluginId}</CardTitle>
        <CardDescription>status: {status}</CardDescription>
      </CardHeader>
      <CardContent>
        <iframe
          ref={iframeRef}
          sandbox="allow-scripts"
          src={`data:text/html,${encodeURIComponent(PLUGIN_UI_HTML)}`}
          title={pluginId}
          className="h-40 w-full rounded-lg border border-input"
        />
      </CardContent>
      <CardFooter>
        <Button onClick={handleActivate} disabled={status === "active"}>
          Activate plugin
        </Button>
      </CardFooter>
    </Card>
  );
}
