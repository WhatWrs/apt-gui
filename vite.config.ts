import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri 要求固定端口与 host 0.0.0.0
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "0.0.0.0",
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
});
