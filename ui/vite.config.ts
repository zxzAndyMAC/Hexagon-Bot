import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vitest/config'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
      '@hexagon/protocol-ts': fileURLToPath(new URL('../packages/protocol-ts/src/index.ts', import.meta.url)),
    },
  },
  clearScreen: false,
  test: { environment: 'happy-dom' },
  server: {
    port: 1420,
    strictPort: true,
    fs: {
      allow: ['..'],
    },
  },
})
