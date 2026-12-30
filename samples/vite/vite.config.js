import { defineConfig } from "vite";

// Podnest serves the built files itself. This is only for running the app without it.
export default defineConfig({
  preview: {
    host: "0.0.0.0",
    port: Number(process.env.PORT) || 8080,
    strictPort: true,
    // The preview server refuses unknown domains unless told otherwise.
    allowedHosts: true,
  },
});
