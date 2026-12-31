import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    // `make dev` runs `web` there.
    proxy: {
      '/api': {
        target: process.env.PODNEST_WEB ?? 'http://127.0.0.1:3000',
        // `web` compares the page's address with the one it was asked at, and refuses other sites.
        changeOrigin: false,
        // For the terminal.
        ws: true,
      },
    },
  },
  // The page may only load its own files, so nothing is written into it as `data:`.
  build: { assetsInlineLimit: 0 },
})
