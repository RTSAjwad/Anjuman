import { reactRouter } from "@react-router/dev/vite";
import tailwindcss from "@tailwindcss/vite";
import wasm from "vite-plugin-wasm";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [wasm(), tailwindcss(), reactRouter()],
  resolve: {
    tsconfigPaths: true,
  },
  // `shared` (the WASM core bridge) and `shared_types` (the generated Event/
  // ViewModel types) are rewritten by codegen whenever the core changes. Exclude
  // them from Vite's dependency pre-bundle so the dev server never serves a stale
  // optimized copy — otherwise, after a core change, the browser can load an old
  // module and throw e.g. "eventX is not a function" or read an undefined view
  // field until a manual cache clear/restart.
  optimizeDeps: {
    exclude: [
      "shared",
      "shared_types",
      "shared_types/app",
      "shared_types/bincode",
    ],
  },
});
