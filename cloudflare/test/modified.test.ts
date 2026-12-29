import { reset } from "cloudflare:test";
import { afterEach, describe, expect, it } from "vitest";
import type { Deleted, Row } from "../src/store";
import { call, del, file, put, putAt } from "./helpers";

afterEach(async () => {
  await reset();
});

const THEN = 1_600_000_000_123;
const LATER = 1_700_000_000_456;

const row = async (res: Response | Promise<Response>) => {
  const answer = await res;
  expect(answer.status).toBe(200);
  return answer.json<Row>();
};
const rows = async () => (await (await call("/v1/changes")).json<{ rows: Row[] }>()).rows;

describe("更新日時", () => {
  it.each(["a.md", "a.png"])("送ったものを返す（%s）", async (path) => {
    expect(await row(putAt(path, "one", 0, THEN))).toMatchObject({ seq: 1, modified: THEN });
    expect(await row(putAt(path, "two", 1, LATER))).toMatchObject({ seq: 2, modified: LATER });
    expect(await rows()).toMatchObject([{ path, modified: LATER }]);
    const got = await call(file(path));
    expect(got.headers.get("Memoris-Modified")).toBe(String(LATER));
    await got.arrayBuffer();
  });

  it("ないか、使えない値なら、サーバーの時刻にする。断らない", async () => {
    const before = Date.now();
    const bad = ["", "abc", "-1", "1.5", "1e3", "0x10", "9007199254740993", "9".repeat(30), "1, 2"];
    const answers = [await put("none.md", "x", 0)];
    for (const [i, value] of bad.entries()) answers.push(await putAt(`${i}.md`, "x", 0, value));
    for (const answer of answers) {
      const { modified } = await row(answer);
      expect(modified).toBeGreaterThanOrEqual(before);
      expect(modified).toBeLessThanOrEqual(Date.now());
    }
    expect(await row(putAt("first.md", "x", 0, 0))).toMatchObject({ modified: 0 });
  });

  it.each(["a.md", "a.png"])("同じ中身の送り直しと、大文字小文字だけの変更では変わらない（%s）", async (path) => {
    await putAt(path, "one", 0, THEN);
    expect(await row(putAt(path, "one", 0, LATER))).toMatchObject({ seq: 1, modified: THEN });
    const upper = path.toUpperCase();
    expect(await row(putAt(upper, "one", 1, LATER))).toMatchObject({ path: upper, seq: 2, modified: THEN });
    // 中身も変えたなら、変わる
    expect(await row(putAt(path, "two", 2, LATER))).toMatchObject({ path, seq: 3, modified: LATER });
  });

  it("消しても残り、/v1/deleted にも出る。作り直せば新しくなる", async () => {
    await putAt("a.md", "one", 0, THEN);
    expect(await row(del("a.md", 1))).toMatchObject({ deleted: true, modified: THEN });
    const { files } = await (await call("/v1/deleted")).json<{ files: Deleted[] }>();
    expect(files).toMatchObject([{ path: "a.md", modified: THEN }]);
    expect(await row(putAt("a.md", "one", 0, LATER))).toMatchObject({ seq: 3, modified: LATER });
  });
});
