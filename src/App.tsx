import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardHeader,
  CardTitle,
  CardDescription,
  CardContent,
} from "@/components/ui/card";
import { PluginPanel } from "@/components/PluginPanel";

// Fixture wiring for issue #44's acceptance demo only (not a real plugin
// discovery mechanism — that's a future issue). `npm run tauri dev` runs
// the Rust side with `src-tauri/` as its working directory, so this is
// relative to that.
const FIXTURE_PLUGIN_ID = "test.host-function-plugin";
const FIXTURE_MANIFEST_PATH = "tests/fixtures/host-function-plugin/manifest.json";

function App() {
  const [greetMsg, setGreetMsg] = useState("");
  const [name, setName] = useState("");

  async function greet() {
    // Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
    setGreetMsg(await invoke("greet", { name }));
  }

  return (
    <main className="container mx-auto flex min-h-screen max-w-md flex-col items-center justify-center gap-4 p-8">
      <Card>
        <CardHeader>
          <CardTitle>Welcome to Argoptic</CardTitle>
          <CardDescription>shadcn/ui + Tailwind design system</CardDescription>
        </CardHeader>
        <CardContent>
          <form
            className="flex gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              greet();
            }}
          >
            <input
              id="greet-input"
              className="flex h-8 flex-1 rounded-lg border border-input bg-background px-2.5 text-sm outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
              onChange={(e) => setName(e.currentTarget.value)}
              placeholder="Enter a name..."
            />
            <Button type="submit">Greet</Button>
          </form>
          {greetMsg && <p className="mt-3 text-sm">{greetMsg}</p>}
        </CardContent>
      </Card>
      <PluginPanel pluginId={FIXTURE_PLUGIN_ID} manifestPath={FIXTURE_MANIFEST_PATH} />
    </main>
  );
}

export default App;
