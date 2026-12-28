import { reset, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import { call, DAY, del, notes, put, sha256, sql } from "./helpers";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

// 使っている画像をたくさん置いた状態にする。hash が小さいので、走査では先に読まれる
async function manyPictures(count: number) {
  await sql(
    `WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
     INSERT INTO blobs (hash, size, stored, added_at) SELECT printf('!%06d', i), 1, 1, 0 FROM n`,
    count,
  );
  await sql(
    `INSERT INTO files (key, path, seq, hash, size, kind)
     SELECT 'p/' || hash, 'p/' || hash, -rowid, hash, size, 'image' FROM blobs`,
  );
}

// 要求 1 回で Durable Object が読む行の数
async function rowsRead(request: () => Promise<Response>): Promise<number> {
  const cursors: { rowsRead: number }[] = [];
  await runInDurableObject(notes(), (_, state) => {
    const exec = state.storage.sql.exec.bind(state.storage.sql);
    vi.spyOn(state.storage.sql, "exec").mockImplementation((query: string, ...values: unknown[]) => {
      const cursor = exec(query, ...values);
      cursors.push(cursor);
      return cursor;
    });
  });
  const res = await request();
  expect(res.status).toBe(200);
  await res.arrayBuffer();
  vi.restoreAllMocks();
  return cursors.reduce((sum, cursor) => sum + cursor.rowsRead, 0);
}

const requests: [string, () => Promise<Response>][] = [
  ["status", () => call("/v1/status")],
  ["changes", () => call("/v1/changes?since=1000000")],
  ["メモの PUT", () => put("a.md", "note", 0)],
  ["画像の PUT", () => put("a.png", "picture", 0)],
  ["同じ中身の画像の PUT", async () => (await put("b.png", "same", 0), put("c.png", "same", 0))],
];

const alarmAt = () => runInDurableObject(notes(), (_, state) => state.storage.getAlarm());

describe("読む行の数", () => {
  it.each(requests)("%s は、画像が増えても変わらない（alarm あり）", async (_, request) => {
    await put("x.md", "x", 0);
    await del("x.md", 1);
    expect(await alarmAt()).not.toBeNull();
    await manyPictures(1000);
    expect(await rowsRead(request)).toBeLessThan(60);
  });

  it.each(requests)("%s は、画像が増えても変わらない（alarm なし）", async (_, request) => {
    await manyPictures(1000);
    expect(await alarmAt()).toBeNull();
    expect(await rowsRead(request)).toBeLessThan(60);
  });
});

describe("画像の合計", () => {
  // 覚えている合計と、表を数えた合計
  async function totals() {
    const [row] = await sql<{ kept: number; actual: number }>(
      `SELECT (SELECT value FROM meta WHERE name = 'image_bytes') AS kept,
              (SELECT COALESCE(SUM(size), 0) FROM blobs) AS actual`,
    );
    expect(row.kept).toBe(row.actual);
    return row.kept;
  }

  const age = () =>
    sql("UPDATE deleted SET deleted_at = deleted_at - ?", 31 * DAY).then(() =>
      sql("UPDATE blobs SET added_at = added_at - ?", 31 * DAY),
    );

  it("置く、同じ中身を置く、拒まれる、片付ける、のどれでも合う", async () => {
    await put("a.png", "abc", 0);
    expect(await totals()).toBe(3);
    await put("b.png", "abc", 0);
    expect(await totals()).toBe(3);
    // 違う hash（予約だけが残る）と、古い base（R2 には入る）
    expect((await put("c.png", "12345", 0, await sha256("x"))).status).toBe(400);
    expect(await totals()).toBe(8);
    expect((await put("a.png", "1234567", 9)).status).toBe(409);
    expect(await totals()).toBe(15);

    await del("a.png", 1);
    await del("b.png", 2);
    await age();
    await runInDurableObject(notes(), (instance) => {
      vi.spyOn(instance["env"].IMAGES, "delete").mockRejectedValue(new Error("R2 is down"));
    });
    vi.spyOn(console, "error").mockImplementation(() => {});
    await runDurableObjectAlarm(notes());
    expect(await totals()).toBe(15);

    vi.restoreAllMocks();
    await runDurableObjectAlarm(notes());
    expect(await totals()).toBe(0);
    expect((await call("/v1/status")).headers.get("Memoris-Usage")!.split(" ")[1]).toBe("0");
  });

  it("同時に置いても合う", async () => {
    await Promise.all(["a", "bb", "ccc", "ccc"].map((body, i) => put(`${i}.png`, body, 0)));
    expect(await totals()).toBe(6);
  });

  it("予約を取り消すと、合計も戻る", async () => {
    await runInDurableObject(notes(), (_, state) => {
      expect(() =>
        state.storage.transactionSync(() => {
          state.storage.sql.exec("INSERT INTO blobs (hash, size, added_at) VALUES ('h', 5, 0)");
          throw new Error("rollback");
        }),
      ).toThrow("rollback");
    });
    expect(await totals()).toBe(0);
  });
});
