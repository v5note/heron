import { fileURLToPath, URL } from "node:url";
import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

// The Tauri shell loads ../dist/index.html; a fixed port keeps that path stable.
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  resolve: {
    alias: {
      "@releases": fileURLToPath(new URL("../releases", import.meta.url)),
    },
  },
  server: {
    port: 5183,
    strictPort: true,
    fs: {
      allow: [fileURLToPath(new URL("..", import.meta.url))],
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2021",
    // Brand art (the two rail logos) is hundreds of KB: never let it become a base64 blob inside
    // the entry chunk, where it would be parsed before anything renders. Emit it as a file.
    assetsInlineLimit: (file) => (/logo.*\.png$/.test(file) ? false : undefined),
  },
});
