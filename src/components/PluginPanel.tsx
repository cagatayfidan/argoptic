import { useEffect, useRef, useState } from "react";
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

/** Matches the `ServerInfo` struct `get_server_info` (lib.rs) returns. */
interface ServerInfo {
  port: number;
  token: string;
}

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
  const [serverInfo, setServerInfo] = useState<ServerInfo | null>(null);

  usePluginBridge(pluginId, iframeRef);

  useEffect(() => {
    invoke<ServerInfo>("get_server_info").then(setServerInfo);
  }, []);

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
        {serverInfo && (
          <iframe
            ref={iframeRef}
            sandbox="allow-scripts"
            src={`http://127.0.0.1:${serverInfo.port}/plugins/${pluginId}/`}
            title={pluginId}
            className="h-40 w-full rounded-lg border border-input"
          />
        )}
      </CardContent>
      <CardFooter>
        <Button onClick={handleActivate} disabled={status === "active"}>
          Activate plugin
        </Button>
      </CardFooter>
    </Card>
  );
}
