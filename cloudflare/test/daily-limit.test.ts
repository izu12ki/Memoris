import { reset, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import worker from "../src/index";
import { call, file, KEY, notes, put } from "./helpers";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

// Cloudflare の文書には「エラーになる」としかない。言葉は、使っている人たちの報告にあるもの
const LIMITS = ["rows read", "rows written", "rows read or written", "duration", "volume of requests"].map(
  (what) => `Exceeded allowed ${what} in Durable Objects free tier.`,
);

const status = (message: string, key = KEY) => {
  const server = () => Promise.reject(new Error(message));
  const broken = { idFromName: () => null, get: () => ({ server }) } as unknown as typeof env.NOTES;
  const request = new Request("https://example.com/v1/status", { headers: { Authorization: `Bearer ${key}` } });
  return worker.fetch(request, { ...env, NOTES: broken });
};

describe("無料プランの 1 日の上限", () => {
  it.each(LIMITS)("Durable Object が動かなければ、429 daily-limit（%s）", async (message) => {
    const res = await status(message);
    expect(res.status).toBe(429);
    expect(await res.json()).toEqual({ error: "daily-limit" });
    expect(res.headers.get("Memoris-Api")).toBe("1");
    // どちらも、Durable Object に聞かないと分からない
    expect([res.headers.get("Memoris-Server"), res.headers.get("Memoris-Usage")]).toEqual([null, null]);
  });

  it("途中で達しても同じ", async () => {
    await put("a.md", "one", 0);
    await runInDurableObject(notes(), (_, state) => {
      vi.spyOn(state.storage.sql, "exec").mockImplementation(() => {
        throw new Error(LIMITS[0]);
      });
    });
    for (const res of [await put("a.md", "two", 1), await call(file("a.md")), await call("/v1/changes")])
      expect([res.status, await res.json()]).toEqual([429, { error: "daily-limit" }]);
  });

  it("ほかの失敗を、1 日の上限とは言わない", async () => {
    for (const message of [
      "Durable Object is overloaded. Too many requests queued.",
      "Exceeded the account's spending cap for Durable Objects",
      "Exceeded allowed storage in Durable Objects free tier.",
      "internal error",
    ])
      await expect(status(message)).rejects.toThrow(message);
  });

  it("鍵が違えば、上限のことも教えない", async () => {
    expect((await status(LIMITS[0], "wrong-key-0123456789abcdef012345678")).status).toBe(401);
  });
});
