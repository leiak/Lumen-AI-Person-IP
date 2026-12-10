import { defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  test: {
    /**
     * 默认用 node 环境。
     *
     * 本机 Node 是 22.13.1，缺 `zlib.createZstdDecompress`（Node ≥ 22.15 才有），
     * 而 jsdom 31 依赖的 undici 8 在 **import 阶段**就会解引用它并抛
     * `Cannot read properties of undefined (reading 'bind')`——
     * 也就是 jsdom 环境一加载就崩，与测试内容无关。
     *
     * S0 的测试（api 层的错误处理）不需要 DOM，所以先用 node 环境。
     * 将来写 Vue 组件测试时，在该测试文件顶部加一行
     * `// @vitest-environment jsdom`，并先把 Node 升到 ≥ 22.15
     * （或把 jsdom 降到不依赖 undici 8 的版本）。
     */
    environment: 'node',
    globals: true,
    include: ['src/**/*.test.ts'],
  },
})
