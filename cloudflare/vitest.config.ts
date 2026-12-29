import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

const REALLY_FULL = "test/really-full.test.ts";

const project = (name: string, test: { include: string[]; exclude?: string[] }, compatibilityFlags: string[] = []) => ({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc" },
      // テストだけで使う鍵
      miniflare: { bindings: { MEMORIS_KEY: "test-key-0123456789abcdef0123456789" }, compatibilityFlags },
    }),
  ],
  test: { name, ...test },
});

export default defineConfig({
  test: {
    projects: [
      project("worker", { include: ["test/*.test.ts"], exclude: [REALLY_FULL] }),
      // データベースの大きさの上限を決める setMaxPageCountForTest は、experimental のときだけある
      project("really-full", { include: [REALLY_FULL] }, ["experimental"]),
    ],
  },
});
