import { svelte } from "@sveltejs/vite-plugin-svelte";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";

// `npm run dev` serves the UI with hot reload and forwards the API to a
// running karmad.
export default defineConfig({
  plugins: [svelte(), tailwindcss()],
  server: {
    proxy: {
      "/api": { target: "http://127.0.0.1:5030", ws: true },
    },
  },
  build: { outDir: "dist", emptyOutDir: true },
});
