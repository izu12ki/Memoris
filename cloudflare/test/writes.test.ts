import { reset } from "cloudflare:test";
import { afterEach, describe, expect, it, vi } from "vitest";
import { del, put, rows } from "./helpers";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

// 無料プランで 1 日に書ける行には上限がある。ある行は、入れ直さずに書き換える
describe("書く行の数", () => {
  // 前の本文を消す 1、番号を進める 1、本文 1、files の行 1 と、seq と hash の索引 2
  it("メモを保存し直す", async () => {
    await put("a.md", "one", 0);
    expect((await rows(() => put("a.md", "two", 1))).written).toBe(6);
  });

  it("新しいメモ", async () => {
    await put("a.md", "one", 0);
    expect((await rows(() => put("b.md", "two", 0))).written).toBe(6);
  });

  it("画像を置き換える", async () => {
    await put("a.png", "one", 0);
    expect((await rows(() => put("a.png", "two", 1))).written).toBe(9);
  });

  it("メモを消す", async () => {
    await put("a.md", "one", 0);
    expect((await rows(() => del("a.md", 1))).written).toBe(6);
  });

  it("同じ中身を送り直しても、書かない", async () => {
    await put("a.md", "one", 0);
    expect((await rows(() => put("a.md", "one", 0))).written).toBe(0);
  });
});
