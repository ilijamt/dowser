import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  // Relative asset paths, so the bundle works from any path the daemon serves it on.
  base: './',
  build: { outDir: '../dist/web', emptyOutDir: true },
  server: {
    // dowserd serves the API on :8787 while `pnpm dev` serves the UI.
    proxy: { '/api': 'http://127.0.0.1:8787' },
  },
})
