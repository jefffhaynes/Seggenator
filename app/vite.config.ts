import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// `npm run dev` serves the front end with hot reload and forwards /rpc and /files to a running app
// server. Start one with `dseg app --sim --no-open --dev-origin http://localhost:5173`, then
// open http://localhost:5173/#token=<token it printed>. DSEG_APP_SERVER says where it
// listens (default http://127.0.0.1:7878).
const server = process.env.DSEG_APP_SERVER ?? "http://127.0.0.1:7878";

export default defineConfig({
  plugins: [react()],
  build: {
    target: "es2022",
    chunkSizeWarningLimit: 1200,
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      "/rpc": { target: server, ws: true, changeOrigin: true },
      "/files": { target: server, changeOrigin: true },
    },
  },
});
