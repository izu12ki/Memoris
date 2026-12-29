import { reset, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import worker from "../src/index";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MAX_IMAGE_BYTES, MAX_IMAGES_TOTAL_BYTES } from "../src/store";
import { call, DAY, del, file, KEY, notes, put, sha256, sql, text } from "./helpers";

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
    expect(await res.json()).toEqual({
      path: "img/a.png",
      seq: 1,
      hash,
      size: 6,
      kind: "image",
      modified: expect.any(Number),
      deleted: false,
    });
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
    ["a.pdf", "application/octet-stream"],
    // オブジェクトが元から持つ名前は、拡張子ではない
    ["a.constructor", "application/octet-stream"],
    ["README", "application/octet-stream"],
  ])("%s の Content-Type は %s", async (path, type) => {
    await put(path, "x", 0);
    const got = await call(file(path));
    expect(got.headers.get("Content-Type")).toBe(type);
    expect(got.headers.get("X-Content-Type-Options")).toBe("nosniff");
    await got.arrayBuffer();
  });

  // 用意した Worker は新しくならない。後の Memoris が同期するものを増やしても、受け取れるようにする
  it.each(["a.pdf", "docs/README", "a.svg"])("今の Memoris が送らないファイルも、画像と同じに扱う（%s）", async (path) => {
    const res = await put(path, "contents", 0);
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ path, seq: 1, size: 8, kind: "image" });
    expect(usage(res)[1]).toBe(8);
    expect(await keys()).toEqual([await sha256("contents")]);
    expect(await text(await call(file(path)))).toBe("contents");
    expect((await put(path, new Uint8Array(MAX_IMAGE_BYTES + 1), 1)).status).toBe(413);
    expect((await del(path, 1)).status).toBe(200);
    expect(await text(await call("/v1/deleted/1"))).toBe("contents");
  });

  it("同じ中身を 2 つの名前で置くと、R2 は 1 つで使用量も 1 回分", async () => {
    await put("a.png", "picture", 0);
    const res = await put("b.png", "picture", 0);
    expect(res.status).toBe(200);
    expect(usage(res)[1]).toBe(7);
    expect(await keys()).toHaveLength(1);
  });

  it("大文字小文字だけ名前を変えても、中身と使用量は同じ", async () => {
    await put("a.png", "picture", 0);
    const res = await put("A.PNG", "picture", 1);
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ path: "A.PNG", seq: 2 });
    expect(usage(res)[1]).toBe(7);
    expect(await text(await call(file("A.PNG")))).toBe("picture");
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
    expect(got.headers.get("X-Content-Type-Options")).toBe("nosniff");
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

  // Content-Length を付けない（chunked の）送り方
  const chunked = (path: string, bytes: Uint8Array, hash: string) =>
    put(path, new ReadableStream({ start: (c) => (c.enqueue(bytes), c.close()) }), 0, hash);

  const blobs = () => sql("SELECT hash, size, stored FROM blobs ORDER BY size");

  // テストの都合で、届く形を決めた要求を Worker に直接渡す
  async function direct(body: string, bucket: Cloudflare.Env["IMAGES"] = env.IMAGES) {
    const request = new Request(`https://example.com${file("a.png")}`, {
      method: "PUT",
      headers: {
        Authorization: `Bearer ${KEY}`,
        "Content-Length": String(body.length),
        "Memoris-Base": "0",
        "Memoris-Hash": await sha256(body),
      },
      body,
    });
    Object.defineProperty(request, "arrayBuffer", {
      value: () => {
        throw new Error("the picture was buffered");
      },
    });
    return worker.fetch(request, { ...env, IMAGES: bucket });
  }

  it("画像は Worker で読み込まず、ハッシュも計算せずに R2 へ流す", async () => {
    const digest = vi.spyOn(crypto.subtle, "digest");
    const res = await direct("picture");
    expect(res.status).toBe(200);
    // 認証の 2 回と、テストが Memoris-Hash を作る 1 回だけ
    expect(digest).toHaveBeenCalledTimes(3);
    expect(await text(await call(file("a.png")))).toBe("picture");
  });

  it("中身の違い以外の R2 の失敗は、bad-hash にしない", async () => {
    const broken = { put: () => Promise.reject(new Error("put: We encountered an internal error. (10001)")) };
    await expect(direct("picture", broken as unknown as R2Bucket)).rejects.toThrow("10001");
    expect(await (await call("/v1/changes")).json()).toMatchObject({ rows: [] });
  });

  it("違う hash の画像は 400 で、行を作らず、予約は片付けで消える", async () => {
    const res = await put("a.png", "picture", 0, await sha256("other"));
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual({ error: "bad-hash" });
    expect(res.headers.get("Memoris-Usage")).not.toBeNull();
    expect(await (await call("/v1/changes")).json()).toMatchObject({ rows: [] });
    expect(await keys()).toEqual([]);

    await sql("UPDATE blobs SET added_at = added_at - ?", 2 * DAY);
    expect(await runDurableObjectAlarm(notes())).toBe(true);
    expect(await blobs()).toEqual([]);
    expect(usage(await call("/v1/status"))[1]).toBe(0);
  });

  it("ある画像の hash で違う中身を送っても、前の画像も使用量も変わらない", async () => {
    await put("a.png", "abc", 0);
    const hash = await sha256("abc");
    for (const [path, base] of [["a.png", 1], ["b.png", 0]] as const) {
      const res = await put(path, "something longer", base, hash);
      expect(res.status).toBe(400);
      expect(usage(res)[1]).toBe(3);
    }
    expect(await blobs()).toEqual([{ hash, size: 3, stored: 1 }]);
    expect(await text(await call(file("a.png")))).toBe("abc");
    expect((await (await call("/v1/changes")).json<{ rows: unknown[] }>()).rows).toHaveLength(1);
  });

  it("形の違う Memoris-Hash は、予約する前に 400", async () => {
    const hash = await sha256("picture");
    for (const bad of ["", "abc", hash.toUpperCase(), `${hash}0`, "g".repeat(64)]) {
      const res = await put("a.png", "picture", 0, bad);
      expect([bad, res.status]).toEqual([bad, 400]);
      expect(await res.json()).toEqual({ error: "bad-hash" });
    }
    expect(await blobs()).toEqual([]);
  });

  it("chunked の画像も入り、実際の大きさで数える", async () => {
    const res = await chunked("a.png", new TextEncoder().encode("picture"), await sha256("picture"));
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ size: 7 });
    expect(usage(res)[1]).toBe(7);
    expect((await chunked("b.png", new Uint8Array(3), await sha256("x"))).status).toBe(400);
  });

  it("chunked でも 25,000,000 バイトを超えれば 413 で、予約しない", async () => {
    const res = await chunked("a.png", new Uint8Array(MAX_IMAGE_BYTES + 1), "0".repeat(64));
    expect(res.status).toBe(413);
    expect(await res.json()).toEqual({ error: "too-large" });
    expect(await blobs()).toEqual([]);
  });

  it("空の画像は、大きさ 0 で入る", async () => {
    const res = await put("a.png", "", 0);
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ size: 0 });
    expect(await text(await call(file("a.png")))).toBe("");
    expect((await put("b.png", "", 0, await sha256("x"))).status).toBe(400);
  });

  it("拒まれた予約の小さい大きさで、後の PUT が上限を抜けない", async () => {
    await fill(MAX_IMAGES_TOTAL_BYTES - 3);
    expect((await put("a.png", "a", 0, await sha256("abcdef"))).status).toBe(400);
    const res = await put("a.png", "abcdef", 0);
    expect(res.status).toBe(507);
    expect(usage(res)[1]).toBeLessThanOrEqual(MAX_IMAGES_TOTAL_BYTES);
  });
});
