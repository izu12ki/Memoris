import { reset, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it } from "vitest";
import { DAY, del, notes, put, sql } from "./helpers";

afterEach(async () => {
  await reset();
});

/** これより 1 ページも増えないようにする。増える書き込みは、本物の上限と同じ SQLITE_FULL になる */
const freeze = () =>
  runInDurableObject(notes(), (_, state) => {
    // 今の大きさより小さい値は、今の大きさになる
    (state.storage.sql as unknown as { setMaxPageCountForTest(pages: number): void }).setMaxPageCountForTest(1);
  });

const alarmAt = () => runInDurableObject(notes(), (_, state) => state.storage.getAlarm());

const age = async (table: "deleted" | "blobs", column: "deleted_at" | "added_at") =>
  sql(`UPDATE ${table} SET ${column} = ${column} - ?`, 31 * DAY);

// 上限を手前で止めるので、ふだんはここまで増えない。それでも、片付けが空きを作れることを確かめる
describe("データベースが本当にいっぱいのとき", () => {
  it("片付けは本文を消し、空いたところにまた書ける", async () => {
    for (let i = 1; i <= 10; i++) await put(`n${i}.md`, `${i % 10}`.repeat(50_000), 0);
    for (let i = 1; i <= 9; i++) await del(`n${i}.md`, i);
    await age("deleted", "deleted_at");
    await del("n10.md", 10);
    await freeze();
    expect((await put("new.md", "x".repeat(50_000), 0)).status).toBe(507);

    expect(await runDurableObjectAlarm(notes())).toBe(true);
    expect(await sql("SELECT COUNT(*) AS n FROM bodies")).toEqual([{ n: 1 }]);
    // まだ 30 日たっていないものがあるので、次の回も入る
    expect(await alarmAt()).toBeGreaterThan(Date.now());
    expect((await put("new.md", "x".repeat(50_000), 0)).status).toBe(200);
  });

  it("空くものが画像の行だけでも、片付けは行を消し、合計も合わせる", async () => {
    await put("a.png", "one", 9);
    await put("b.png", "three", 9);
    await age("blobs", "added_at");
    await put("c.png", "x", 9);
    await freeze();
    expect((await put("new.md", "x".repeat(50_000), 0)).status).toBe(507);

    expect(await runDurableObjectAlarm(notes())).toBe(true);
    expect(await sql("SELECT size FROM blobs")).toEqual([{ size: 1 }]);
    expect(await sql("SELECT value FROM meta WHERE name = 'image_bytes'")).toEqual([{ value: 1 }]);
    expect(await alarmAt()).toBeGreaterThan(Date.now());
  });
});
