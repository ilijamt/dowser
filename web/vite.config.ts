import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  // Relative asset paths, so the bundle works from any path the daemon serves it on.
  base: './',
  build: {
    outDir: '../dist/web',
    emptyOutDir: true,
    // OpenVue is one ~600 KB chunk (~135 KB gzipped). Splitting it (maxSize) made its chunks
    // import each other in a cycle, so a component read another's export before it existed:
    // Dialog got no Portal, rendered in place and was painted over by sticky table headers.
    chunkSizeWarningLimit: 640,
    rolldownOptions: {
      output: {
        // Libraries in chunks of their own, so an update of dowser's code leaves them cached.
        codeSplitting: {
          includeDependenciesRecursively: false,
          groups: [
            { name: 'openvue', test: /[\\/](openvue|@openvue)[\\/]/, priority: 2 },
            { name: 'openuxkit', test: /[\\/]@openuxkit[\\/]/, priority: 2 },
            { name: 'vue', test: /[\\/]node_modules[\\/](@vue|vue|pinia)[\\/]/, priority: 1 },
          ],
        },
      },
    },
  },
  server: {
    // dowserd serves the API on :8787 while `pnpm dev` serves the UI.
    proxy: { '/api': 'http://127.0.0.1:8787' },
  },
})
