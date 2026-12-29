import { reset, runDurableObjectAlarm } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, describe, expect, it } from "vitest";
import { call, DAY, del, file, leaveRoom, notes, put, sha256, sql, text } from "./helpers";

afterEach(async () => {
  await reset();
});

const size = async (res: Response | Promise<Response>) =>
  Number((await res).headers.get("Memoris-Usage")!.split(" ")[0]);

const row = async (path: string) =>
  (await sql("SELECT path, seq, hash, deleted_at IS NOT NULL AS deleted FROM files WHERE path = ?", path))[0];

describe("メモの合計の上限", () => {
  it("超えるメモは 507 で、何も変えない。入る大きさなら入る", async () => {
    await put("a.md", "one", 0);
    const max = await leaveRoom(20_000);
    const before = await size(call("/v1/status"));
    const res = await put("big.md", "x".repeat(20_001), 0);
    expect(res.status).toBe(507);
    expect(await res.json()).toEqual({ error: "full" });
    expect(await size(res)).toBe(before);
    expect(await row("big.md")).toBeUndefined();
    const fits = await put("fits.md", "x".repeat(8_000), 0);
    expect([fits.status, await fits.json()]).toMatchObject([200, { seq: 2 }]);
    expect(await size(call("/v1/status"))).toBeLessThanOrEqual(max);
  });

  it("書き換えは、増える分だけを数える", async () => {
    await put("a.md", "x".repeat(50_000), 0);
    await leaveRoom(1_000);
    expect((await put("a.md", "y".repeat(51_001), 1)).status).toBe(507);
    expect(await text(await call(file("a.md")))).toBe("x".repeat(50_000));
    expect((await put("a.md", "y".repeat(50_000), 1)).status).toBe(200);
    expect((await put("a.md", "short", 2)).status).toBe(200);
  });

  it("上限を超えていても、消す、読む、送り直す、大文字小文字だけの変更はできる", async () => {
    await put("a.md", "one", 0);
    await put("b.md", "two", 0);
    await put("p.png", "picture", 0);
    await leaveRoom(-1);
    expect((await put("a.md", "one", 0)).status).toBe(200);
    expect((await put("A.md", "one", 1)).status).toBe(200);
    expect(await text(await call(file("A.md")))).toBe("one");
    expect((await put("P.png", "picture", 3)).status).toBe(200);
    expect((await del("b.md", 2)).status).toBe(200);
    expect((await del("P.png", 5)).status).toBe(200);
    expect(await (await call("/v1/changes")).json()).toMatchObject({
      rows: [
        { path: "A.md", seq: 4, deleted: false },
        { path: "b.md", seq: 6, deleted: true },
        { path: "P.png", seq: 7, deleted: true },
      ],
    });
    expect((await call("/v1/deleted/1")).status).toBe(200);
  });

  it("上限を超えていても、増えない書き換えはできる。増えるものと新しいメモは、空でも断る", async () => {
    await put("a.md", "three", 0);
    await leaveRoom(-1);
    expect((await put("a.md", "longer", 1)).status).toBe(507);
    expect((await put("a.md", "other", 1)).status).toBe(200);
    expect((await put("A.md", "two", 2)).status).toBe(200);
    expect(await text(await call(file("A.md")))).toBe("two");
    expect((await put("a.md", "", 3)).status).toBe(200);
    expect((await put("b.md", "", 0)).status).toBe(507);
    // 消したものを作り直すのも、新しいメモ
    await del("a.md", 4);
    expect((await put("a.md", "", 5)).status).toBe(507);
  });

  it("上限を超えていれば、大文字小文字と一緒に中身も増やすことはできない", async () => {
    await put("a.md", "one", 0);
    await leaveRoom(-1);
    expect((await put("A.md", "longer", 1)).status).toBe(507);
    expect(await row("a.md")).toMatchObject({ seq: 1, hash: await sha256("one") });
  });

  it("いっぱいでも、古い base には 409 を返す", async () => {
    await put("a.md", "one", 0);
    await leaveRoom(-1);
    expect((await put("a.md", "longer", 9)).status).toBe(409);
    expect((await put("A.md", "longer", 9)).status).toBe(409);
  });

  it("上限を超えていれば、新しい画像は R2 に置く前に 507。ある画像の新しい行も断る", async () => {
    await put("a.png", "picture", 0);
    await leaveRoom(-1);
    expect((await put("b.png", "other", 0)).status).toBe(507);
    expect((await env.IMAGES.list()).objects.map((o) => o.key)).toEqual([await sha256("picture")]);
    expect(await sql("SELECT hash FROM blobs")).toHaveLength(1);
    expect((await put("c.png", "picture", 0)).status).toBe(507);
    expect(await row("c.png")).toBeUndefined();
  });

  it("消した分は 30 日後の片付けで空き、また使える", async () => {
    for (let i = 0; i < 5; i++) await put(`n${i}.md`, `${i}`.repeat(50_000), 0);
    const max = await leaveRoom(4_000);
    const full = await size(call("/v1/status"));
    expect((await put("new.md", "x".repeat(200_000), 0)).status).toBe(507);
    for (let i = 0; i < 5; i++) expect((await del(`n${i}.md`, i + 1)).status).toBe(200);
    // 消してすぐは、30 日残す中身の分が空かない
    expect((await put("new.md", "x".repeat(200_000), 0)).status).toBe(507);

    await sql("UPDATE deleted SET deleted_at = deleted_at - ?", 31 * DAY);
    expect(await runDurableObjectAlarm(notes())).toBe(true);
    expect(await size(call("/v1/status"))).toBeLessThan(full - 240_000);
    expect((await put("new.md", "x".repeat(200_000), 0)).status).toBe(200);
    expect(await size(call("/v1/status"))).toBeLessThanOrEqual(max);
  });
});
