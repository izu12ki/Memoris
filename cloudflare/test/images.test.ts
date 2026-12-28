import { reset, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MAX_IMAGE_BYTES, MAX_IMAGES_TOTAL_BYTES } from "../src/store";
import { call, del, file, notes, put, sha256, sql, text } from "./helpers";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

const keys = async () => (await env.IMAGES.list()).objects.map((o) => o.key);

const usage = (res: Response) => res.headers.get("Memoris-Usage")!.split(" ").map(Number);

// R2 に置かずに、画像の合計だけを進める
const fill = (size: number) => sql("INSERT INTO blobs (hash, size, added_at) VALUES ('filler', ?, ?)", size, Date.now());

describe("画像", () => {
  it("PUT した中身を GET でき、R2 のキーは hash", async () => {
    const bytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0, 255]);
    const hash = await sha256(bytes);
    const res = await put("img/a.png", bytes, 0);
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ path: "img/a.png", seq: 1, hash, size: 6, kind: "image", deleted: false });
    expect(await keys()).toEqual([hash]);

    const got = await call(file("img/a.png"));
    expect(got.status).toBe(200);
    expect(got.headers.get("Memoris-Seq")).toBe("1");
    expect(got.headers.get("Memoris-Hash")).toBe(hash);
    expect(new Uint8Array(await got.arrayBuffer())).toEqual(bytes);
  });

  it.each([
    ["a.png", "image/png"],
    ["a.JPG", "image/jpeg"],
    ["a.jpeg", "image/jpeg"],
    ["a.gif", "image/gif"],
    ["a.webp", "image/webp"],
  ])("%s の Content-Type は %s", async (path, type) => {
    await put(path, "x", 0);
    const got = await call(file(path));
    expect(got.headers.get("Content-Type")).toBe(type);
    await got.arrayBuffer();
  });

  it("同じ中身を 2 つの名前で置くと、R2 は 1 つで使用量も 1 回分", async () => {
    await put("a.png", "picture", 0);
    const res = await put("b.png", "picture", 0);
    expect(res.status).toBe(200);
    expect(usage(res)[1]).toBe(7);
    expect(await keys()).toHaveLength(1);
  });

  it("使用量の 1 つ目はデータベースの大きさ、2 つ目は画像の合計", async () => {
    await put("a.png", "picture", 0);
    await put("b.png", "other", 0);
    await put("a.md", "note", 0);
    const [database, images] = usage(await call("/v1/status"));
    const actual = await runInDurableObject(notes(), (_, state) => state.storage.sql.databaseSize);
    expect(database).toBe(actual);
    expect(images).toBe(12);
  });

  it("25,000,000 バイトは入り、1 バイト多いと 413", async () => {
    expect((await put("max.png", new Uint8Array(MAX_IMAGE_BYTES), 0)).status).toBe(200);
    const res = await put("over.png", new Uint8Array(MAX_IMAGE_BYTES + 1), 0);
    expect(res.status).toBe(413);
    expect(await res.json()).toEqual({ error: "too-large" });
    expect(await keys()).toHaveLength(1);
  });

  it("中身が Memoris-Hash と合わなければ、R2 に置かない", async () => {
    const res = await put("a.png", "one", 0, await sha256("other"));
    expect(res.status).toBe(400);
    expect(await keys()).toEqual([]);
  });

  it("合計が上限を超える PUT は 507。ちょうどは入り、ある中身は置ける", async () => {
    await fill(MAX_IMAGES_TOTAL_BYTES - 3);
    expect((await put("a.png", "abc", 0)).status).toBe(200);
    const res = await put("b.png", "d", 0);
    expect(res.status).toBe(507);
    expect(await res.json()).toEqual({ error: "full" });
    expect(usage(res)[1]).toBe(MAX_IMAGES_TOTAL_BYTES);
    expect(await keys()).toEqual([await sha256("abc")]);
    // 同じ中身は数え直さない
    expect((await put("c.png", "abc", 0)).status).toBe(200);
  });

  it("消した画像も、30 日の間は合計に入る", async () => {
    await put("a.png", "abc", 0);
    const res = await del("a.png", 1);
    expect(usage(res)[1]).toBe(3);
  });

  it("同時の 2 つの PUT が、そろって上限を超えることはない", async () => {
    await fill(MAX_IMAGES_TOTAL_BYTES - 3);
    const results = await Promise.all([put("a.png", "abc", 0), put("b.png", "def", 0)]);
    expect(results.map((r) => r.status).sort()).toEqual([200, 507]);
    expect(await keys()).toHaveLength(1);
  });

  it("消した画像は /v1/deleted から取れる", async () => {
    await put("a.png", "picture", 0);
    await del("a.png", 1);
    expect((await call(file("a.png"))).status).toBe(404);
    expect(await (await call("/v1/deleted")).json()).toMatchObject({
      files: [{ id: 1, path: "a.png", hash: await sha256("picture"), size: 7, kind: "image" }],
    });
    const got = await call("/v1/deleted/1");
    expect(got.status).toBe(200);
    expect(got.headers.get("Content-Type")).toBe("image/png");
    expect(await text(got)).toBe("picture");
  });

  it("R2 から中身がなくなっていたら 404 で、送り直すと戻る", async () => {
    await put("a.png", "picture", 0);
    await env.IMAGES.delete(await sha256("picture"));
    const res = await call(file("a.png"));
    expect(res.status).toBe(404);
    expect(await res.json()).toEqual({ error: "not-found" });
    expect((await put("a.png", "picture", 0)).status).toBe(200);
    expect(await text(await call(file("a.png")))).toBe("picture");

    await del("a.png", 1);
    await env.IMAGES.delete(await sha256("picture"));
    expect((await call("/v1/deleted/1")).status).toBe(404);
  });
});
