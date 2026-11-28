// Builds the shared React interface (../src) for the Electron edition, swapping the Tauri
// APIs for the bridge shims.
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));

export default defineConfig({
  root: here("../"),
  base: "./",
  plugins: [react()],
  resolve: {
    alias: {
      "@tauri-apps/api/core": here("./shims/core.ts"),
      "@tauri-apps/api/event": here("./shims/event.ts"),
      "@tauri-apps/api/app": here("./shims/app.ts"),
      "@tauri-apps/plugin-dialog": here("./shims/dialog.ts"),
      "@tauri-apps/plugin-opener": here("./shims/opener.ts"),
    },
  },
  build: { outDir: here("./dist-ui"), emptyOutDir: true },
});
