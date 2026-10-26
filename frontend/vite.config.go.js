import { defineConfig } from 'vite'
import baseConfig from './vite.config.js'

export default defineConfig({
  ...baseConfig,
  build: {
    ...baseConfig.build,
    outDir: 'C:/Users/admin/Documents/rust/rust-nebula/dist/frontend',
    emptyOutDir: true,
  },
})
