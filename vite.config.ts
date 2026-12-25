import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig(({ mode }) => {
  const extension = mode === 'extension'
  return {
    plugins: [vue()],
    base: './',
    publicDir: extension ? 'extension' : false,
    server: { host: '127.0.0.1', port: 1420, strictPort: true },
    build: {
      outDir: extension ? 'dist-extension' : 'dist',
      assetsInlineLimit: 0,
      target: ['safari15', 'chrome105'],
    },
  }
})
