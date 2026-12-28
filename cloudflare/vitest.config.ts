import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc" },
      // テストだけで使う鍵
      miniflare: { bindings: { MEMORIS_KEY: "test-key-0123456789abcdef0123456789" } },
    }),
  ],
});
