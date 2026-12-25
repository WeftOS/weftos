import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    include: ['test/**/*.test.ts'],
    testTimeout: 90_000,
    hookTimeout: 60_000,
    // The runtime tests spawn hosts and store servers; run files one at a time.
    fileParallelism: false,
  },
});
