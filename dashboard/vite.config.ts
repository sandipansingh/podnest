import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    // `make dev` runs `web` there.
    proxy: { '/api': process.env.PODNEST_WEB ?? 'http://127.0.0.1:3000' },
  },
  // The page may only load its own files, so nothing is written into it as `data:`.
  build: { assetsInlineLimit: 0 },
})
