import { reset, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import { call, DAY, del, file, notes, put, sha256, sql, text } from "./helpers";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

const keys = async () => (await env.IMAGES.list()).objects.map((o) => o.key);

const alarmAt = () => runInDurableObject(notes(), (_, state) => state.storage.getAlarm());

const count = async (table: "blobs" | "bodies" | "deleted") =>
  (await sql<{ n: number }>(`SELECT COUNT(*) AS n FROM ${table}`))[0].n;

// 消した時刻と、画像を置いた時刻を古くする
async function age(ms: number) {
  await sql("UPDATE deleted SET deleted_at = deleted_at - ?", ms);
  await sql("UPDATE blobs SET added_at = added_at - ?", ms);
}

const cleanUp = () => runDurableObjectAlarm(notes());

describe("片付け", () => {
  it("消して 30 日と 1 分で、本文と R2 の中身が消え、印と hash は残る", async () => {
    await put("a.md", "one", 0);
    await put("a.png", "picture", 0);
    await del("a.md", 1);
    await del("a.png", 2);
    await age(30 * DAY + 60_000);
    expect(await cleanUp()).toBe(true);

    expect(await count("deleted")).toBe(0);
    expect(await count("bodies")).toBe(0);
    expect(await count("blobs")).toBe(0);
    expect(await keys()).toEqual([]);
    expect(await sql("SELECT path, hash, deleted_at IS NOT NULL AS gone FROM files ORDER BY path")).toEqual([
      { path: "a.md", hash: await sha256("one"), gone: 1 },
      { path: "a.png", hash: await sha256("picture"), gone: 1 },
    ]);
    // 片付けるものがなくなったら、次の alarm は入れない
    expect(await alarmAt()).toBeNull();
  });

  it("29 日では残り、次の alarm が入る", async () => {
    await put("a.md", "one", 0);
    await put("a.png", "picture", 0);
    await del("a.md", 1);
    await del("a.png", 2);
    await age(29 * DAY);
    expect(await cleanUp()).toBe(true);
    expect(await count("deleted")).toBe(2);
    expect(await count("bodies")).toBe(1);
    expect(await keys()).toHaveLength(1);
    expect(await alarmAt()).toBeGreaterThan(Date.now());
  });

  it("2 つの行が使う画像は、片方を消して 30 日後も残る", async () => {
    await put("a.png", "picture", 0);
    await put("b.png", "picture", 0);
    await del("a.png", 1);
    await age(31 * DAY);
    await cleanUp();
    expect(await count("deleted")).toBe(0);
    expect(await keys()).toHaveLength(1);
    expect(await text(await call(file("b.png")))).toBe("picture");
  });

  it("同じ中身のメモがあっても、使っていない画像は消える", async () => {
    await put("a.md", "same", 0);
    await put("a.png", "same", 0);
    await del("a.png", 2);
    await age(31 * DAY);
    await cleanUp();
    expect(await keys()).toEqual([]);
  });

  it("R2 に置いた後に stale で拒まれた画像は、1 日たつと消える", async () => {
    await put("a.png", "one", 0);
    expect((await put("a.png", "two", 9)).status).toBe(409);
    expect(await keys()).toHaveLength(2);
    // 置いてすぐは、PUT の途中かもしれないので残す
    expect(await cleanUp()).toBe(true);
    expect(await keys()).toHaveLength(2);
    await age(DAY + 60_000);
    expect(await cleanUp()).toBe(true);
    expect(await keys()).toEqual([await sha256("one")]);
    expect(await alarmAt()).toBeNull();
  });

  it("書き換えた前の画像は消える", async () => {
    await put("a.png", "one", 0);
    await put("b.png", "two", 0);
    await age(2 * DAY);
    await cleanUp();
    expect(await alarmAt()).toBeNull();
    // すでにある中身に書き換えても、次の片付けが入る
    await put("a.png", "two", 1);
    await age(2 * DAY);
    expect(await cleanUp()).toBe(true);
    expect(await keys()).toEqual([await sha256("two")]);
  });

  it("予約と行の書き込みの間に片付けが走っても、次の片付けで中身が消えない", async () => {
    await put("a.png", "one", 0);
    const hash = await sha256("picture");
    // 同じ中身の、使っていない古い画像
    await put("b.png", "picture", 9);
    await put("b.png", "picture", 0);
    await del("b.png", 2);
    await sql("DELETE FROM deleted");
    await age(2 * DAY);
    await runInDurableObject(notes(), async (instance) => {
      await instance.reserve(hash, 7);
    });
    await env.IMAGES.put(hash, "picture");
    await cleanUp();
    await runInDurableObject(notes(), async (instance) => {
      await instance.putImage("c.png", hash, 7, 0, null);
    });
    expect(await text(await call(file("c.png")))).toBe("picture");
  });

  it("R2 から消している間に来た同じ中身の PUT は、消し終わってから置く", async () => {
    await put("a.png", "picture", 9);
    await put("a.png", "picture", 0);
    await del("a.png", 1);
    await age(31 * DAY);

    const gate = { deleting: false, open: false };
    await runInDurableObject(notes(), (instance) => {
      const bucket = instance["env"].IMAGES;
      const remove = bucket.delete.bind(bucket);
      vi.spyOn(bucket, "delete").mockImplementation(async (names) => {
        gate.deleting = true;
        while (!gate.open) await scheduler.wait(5);
        await remove(names);
      });
    });
    const cleaning = cleanUp();
    while (!gate.deleting) await scheduler.wait(5);
    const putting = put("b.png", "picture", 0);
    // 待たずに書くと、この間に書き終わり、後から消される
    await scheduler.wait(200);
    gate.open = true;
    expect(await cleaning).toBe(true);
    expect((await putting).status).toBe(200);
    expect(await text(await call(file("b.png")))).toBe("picture");
  });

  it("R2 で消せなければ、何も失わず、後でやり直す", async () => {
    await put("a.png", "picture", 0);
    await del("a.png", 1);
    await age(31 * DAY);
    await runInDurableObject(notes(), (instance) => {
      vi.spyOn(instance["env"].IMAGES, "delete").mockRejectedValue(new Error("R2 is down"));
    });
    vi.spyOn(console, "error").mockImplementation(() => {});
    expect(await cleanUp()).toBe(true);
    expect(await count("blobs")).toBe(1);
    expect(await keys()).toHaveLength(1);
    expect(await alarmAt()).toBeGreaterThan(Date.now());

    vi.restoreAllMocks();
    expect(await cleanUp()).toBe(true);
    expect(await count("blobs")).toBe(0);
    expect(await keys()).toEqual([]);
    expect(await alarmAt()).toBeNull();
  });

  it("片付けるものがなければ、alarm は入れない", async () => {
    await call("/v1/status");
    await put("a.md", "one", 0);
    await put("a.md", "two", 1);
    expect(await alarmAt()).toBeNull();
    expect(await cleanUp()).toBe(false);
  });

  it("alarm は 1 日後で、後の操作で先に延びない", async () => {
    await put("a.md", "one", 0);
    const before = Date.now();
    await del("a.md", 1);
    const first = (await alarmAt())!;
    expect(first).toBeGreaterThanOrEqual(before + DAY);
    expect(first).toBeLessThanOrEqual(Date.now() + DAY);
    await put("a.png", "picture", 0);
    expect(await alarmAt()).toBe(first);
  });
});
