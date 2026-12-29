import { reset, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import worker from "../src/index";
import { MAX_NOTE_BYTES, type Deleted, type Row } from "../src/store";
import { call, del, file, KEY, notes, put, sha256, sql } from "./helpers";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

async function changes(since: number | string = 0): Promise<{ rows: Row[]; next: number; more: boolean }> {
  return (await call(`/v1/changes?since=${since}`)).json();
}

async function deleted(after: number | string = 0): Promise<{ files: Deleted[]; next: number; more: boolean }> {
  return (await call(`/v1/deleted?after=${after}`)).json();
}

describe("認証", () => {
  it("鍵がない、違う鍵は 401 で、使用量は付けない", async () => {
    for (const key of [null, "wrong-key-0123456789abcdef012345678"]) {
      const res = await call("/v1/status", {}, key);
      expect(res.status).toBe(401);
      expect(await res.json()).toEqual({ error: "unauthorized" });
      expect(res.headers.get("Memoris-Api")).toBe("1");
      expect(res.headers.get("Memoris-Usage")).toBeNull();
    }
  });

  it("MEMORIS_KEY が 31 文字なら 500", async () => {
    const short = "k".repeat(31);
    const req = new Request("https://example.com/v1/status", { headers: { Authorization: `Bearer ${short}` } });
    const res = await worker.fetch(req, { ...env, MEMORIS_KEY: short });
    expect(res.status).toBe(500);
    expect(await res.json()).toEqual({ error: "misconfigured" });
  });
});

describe("/v1", () => {
  it("status はサーバーの ID と API の版を返し、ID は変わらない", async () => {
    const first = await call("/v1/status");
    const body = await first.json<{ server: string; api: number }>();
    expect(body).toEqual({
      server: expect.stringMatching(/^[0-9a-f-]{36}$/),
      api: 1,
      limits: {
        noteBytes: 4_000_000,
        fileBytes: 25_000_000,
        notesTotalBytes: 950_000_000,
        filesTotalBytes: 9_500_000_000,
        keepDeletedDays: 30,
      },
    });
    expect(first.headers.get("Memoris-Api")).toBe("1");
    expect(first.headers.get("Memoris-Usage")).toMatch(/^[1-9]\d* 0$/);
    expect(await (await call("/v1/status")).json()).toEqual(body);
  });

  it("鍵の合う要求には、どの答えにもサーバーの ID を付ける", async () => {
    const { server } = await (await call("/v1/status")).json<{ server: string }>();
    const answers = [
      await call("/v1/status"),
      await call("/v1/changes"),
      await put("a.md", "one", 0),
      await put("a.md", "two", 9),
      await put("a.png", "one", 0),
      await put("b.png", "one", 0, "bad"),
      await put("big.md", "a".repeat(MAX_NOTE_BYTES + 1), 0),
      await call(file("a.md")),
      await call(file("none.md")),
      await call(file(".git/a.md")),
      await del("a.md", 1),
      await call("/v1/deleted"),
      await call("/v1/deleted/1"),
      await call("/v1/nothing"),
    ];
    expect(answers.map((res) => res.status)).toEqual([200, 200, 200, 409, 200, 400, 413, 200, 404, 400, 200, 200, 200, 404]);
    expect(answers.map((res) => res.headers.get("Memoris-Server"))).toEqual(answers.map(() => server));
    expect((await call("/v1/status", {}, null)).headers.get("Memoris-Server")).toBeNull();
  });

  it("新規の PUT は seq 1 で、GET は同じ中身", async () => {
    const res = await put("daily/が メモ#1?.md", "本文", 0);
    expect(res.status).toBe(200);
    const hash = await sha256("本文");
    expect(await res.json()).toEqual({ path: "daily/が メモ#1?.md", seq: 1, hash, size: 6, kind: "note", modified: expect.any(Number), deleted: false });

    const got = await call(file("daily/が メモ#1?.md"));
    expect(got.status).toBe(200);
    expect(await got.text()).toBe("本文");
    expect(got.headers.get("Memoris-Seq")).toBe("1");
    expect(got.headers.get("Memoris-Hash")).toBe(hash);
    expect(got.headers.get("Memoris-Usage")).not.toBeNull();
  });

  it("base が古く中身も違う PUT は 409 と今の行", async () => {
    await put("a.md", "one", 0);
    for (const base of [0, 99]) {
      const res = await put("a.md", "two", base);
      expect(res.status).toBe(409);
      expect(await res.json()).toMatchObject({ error: "stale", row: { path: "a.md", seq: 1 } });
      expect(res.headers.get("Memoris-Usage")).not.toBeNull();
    }
  });

  it("base が今の seq なら書き換わる", async () => {
    await put("a.md", "one", 0);
    expect(await (await put("a.md", "two", 1)).json()).toMatchObject({ seq: 2 });
    expect(await (await call(file("a.md"))).text()).toBe("two");
  });

  it("base がない PUT は書き換えない", async () => {
    await put("a.md", "one", 0);
    const res = await call(file("a.md"), {
      method: "PUT",
      headers: { "Memoris-Hash": await sha256("two") },
      body: "two",
    });
    expect(res.status).toBe(409);
    expect(await (await call(file("a.md"))).text()).toBe("one");
  });

  it("同じ中身の PUT は base が古くても 200 で、seq は増えない", async () => {
    await put("a.md", "one", 0);
    const res = await put("a.md", "one", 0);
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ seq: 1 });
    expect((await changes()).next).toBe(1);
  });

  it("Memoris-Hash が中身と合わなければ 400", async () => {
    const res = await put("a.md", "one", 0, await sha256("other"));
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual({ error: "bad-hash" });
    expect(res.headers.get("Memoris-Usage")).not.toBeNull();
    expect((await changes()).rows).toEqual([]);
  });

  it("メモの hash は Durable Object が確かめ、違えば書き換えない", async () => {
    await put("a.md", "one", 0);
    const other = await sha256("other");
    await runInDurableObject(notes(), async (instance) => {
      const body = new TextEncoder().encode("two").buffer as ArrayBuffer;
      expect(await instance.put("a.md", "note", other, 1, body, null)).toMatchObject({ error: "bad-hash" });
    });
    expect((await put("a.md", "two", 1, other)).status).toBe(400);
    expect(await (await call(file("a.md"))).text()).toBe("one");
  });

  it("同時の 2 つの PUT は、片方だけが入る", async () => {
    await put("a.md", "one", 0);
    const results = await Promise.all([put("a.md", "two", 1), put("a.md", "three", 1)]);
    expect(results.map((r) => r.status).sort()).toEqual([200, 409]);
  });

  it("使えないパスは 400", async () => {
    for (const path of ["/v1/files/.git/a.md", "/v1/files/a%2Fb.md", "/v1/files/a%5Cb.md", "/v1/files/a%00.md", "/v1/files/%FF.md", "/v1/files/"]) {
      const res = await call(path);
      expect([path, res.status]).toEqual([path, 400]);
      expect(await res.json()).toEqual({ error: "bad-path" });
    }
  });

  it("NFD のパスは NFC の 1 件になる", async () => {
    await put("か\u3099.md", "one", 0);
    expect(await (await put("が.md", "one", 0)).json()).toMatchObject({ path: "が.md", seq: 1 });
    expect((await changes()).rows).toHaveLength(1);
  });

  it("base が今の seq でなければ、大文字小文字だけ違うパスは 409 name-taken", async () => {
    await put("a.md", "one", 0);
    for (const body of ["one", "two"]) {
      for (const base of [0, 99]) {
        const res = await put("A.md", body, base);
        expect(res.status).toBe(409);
        expect(await res.json()).toEqual({ error: "name-taken" });
      }
    }
    expect((await call(file("A.md"))).status).toBe(404);
  });

  it.each(["one", "two"])("今の seq を base にすると、大文字小文字だけの違う名前に変わる（中身 %s）", async (body) => {
    await put("a.md", "one", 0);
    await put("b.md", "other", 0);
    const res = await put("A.md", body, 1);
    expect(res.status).toBe(200);
    const row = { path: "A.md", seq: 3, hash: await sha256(body), size: 3, kind: "note", modified: expect.any(Number), deleted: false };
    expect(await res.json()).toEqual(row);
    expect((await changes(2)).rows).toEqual([row]);
    expect(await (await call(file("A.md"))).text()).toBe(body);
    expect((await call(file("a.md"))).status).toBe(404);

    // 答えが届かずに送り直しても、seq は増えない
    const again = await put("A.md", body, 1);
    expect(again.status).toBe(200);
    expect(await again.json()).toEqual(row);
    expect((await changes()).next).toBe(3);
    expect(await sql("SELECT COUNT(*) AS n FROM bodies")).toEqual([{ n: 2 }]);
    // 前の名前に戻すにも、今の seq が要る
    expect(await (await put("a.md", body, 1)).json()).toEqual({ error: "name-taken" });
  });

  it.each([0, 2])("消した後は、大文字小文字の違う名前が同じ行に入る（base %i）", async (base) => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    const res = await put("A.md", "two", base);
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ path: "A.md", seq: 3, deleted: false });
    expect((await changes()).rows).toEqual([expect.objectContaining({ path: "A.md", deleted: false })]);
    expect(await (await call(file("A.md"))).text()).toBe("two");
  });

  it("消した行に、別の古い base の PUT は 409", async () => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    const res = await put("a.md", "two", 1);
    expect(res.status).toBe(409);
    expect(await res.json()).toMatchObject({ error: "stale", row: { seq: 2, deleted: true } });
  });

  it("消した後、同じ中身の PUT は行を戻す", async () => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    expect(await (await put("a.md", "one", 0)).json()).toMatchObject({ seq: 3, deleted: false });
  });

  it("DELETE は印と元の hash を残し、もう一度でも 200", async () => {
    await put("a.md", "one", 0);
    const res = await del("a.md", 1);
    expect(res.status).toBe(200);
    const row = { path: "a.md", seq: 2, hash: await sha256("one"), size: 3, kind: "note", modified: expect.any(Number), deleted: true };
    expect(await res.json()).toEqual(row);
    expect((await changes(1)).rows).toEqual([row]);

    const again = await del("a.md", 1);
    expect(again.status).toBe(200);
    expect(await again.json()).toEqual(row);
  });

  it("base が古い DELETE は 409、ないものは 404", async () => {
    await put("a.md", "one", 0);
    const stale = await del("a.md", 9);
    expect(stale.status).toBe(409);
    expect(await stale.json()).toMatchObject({ error: "stale", row: { seq: 1, deleted: false } });
    const missing = await del("b.md", 0);
    expect(missing.status).toBe(404);
    expect(await missing.json()).toEqual({ error: "not-found" });
  });

  it("消した後の GET は 404 で、中身は /v1/deleted から取れる", async () => {
    await put("a.md", "one", 0);
    const before = Date.now();
    await del("a.md", 1);
    for (const query of ["", "?deleted=1"]) expect((await call(`${file("a.md")}${query}`)).status).toBe(404);

    const list = await deleted();
    expect(list).toEqual({
      files: [{ id: 1, path: "a.md", hash: await sha256("one"), size: 3, kind: "note", modified: expect.any(Number), deletedAt: expect.any(Number) }],
      next: 1,
      more: false,
    });
    expect(list.files[0].deletedAt).toBeGreaterThanOrEqual(before);

    const got = await call("/v1/deleted/1");
    expect(got.status).toBe(200);
    expect(got.headers.get("Content-Type")).toBe("text/markdown; charset=utf-8");
    expect(got.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(got.headers.get("Memoris-Usage")).not.toBeNull();
    expect(await got.text()).toBe("one");
  });

  it.each(["a.md", "A.md"])("消した名前を %s で作り直しても、前の中身を取れる", async (path) => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    await put(path, "two", 0);
    expect((await deleted()).files).toMatchObject([{ id: 1, path: "a.md" }]);
    expect(await (await call("/v1/deleted/1")).text()).toBe("one");

    // 2 回目の削除は、別の 1 件になる
    await del(path, 3);
    expect((await deleted()).files).toMatchObject([{ id: 1 }, { id: 2, path }]);
    expect(await (await call("/v1/deleted/2")).text()).toBe("two");
  });

  it("同じ削除をもう一度送っても、消した中身は増えない", async () => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    await del("a.md", 1);
    expect((await deleted()).files).toHaveLength(1);
  });

  it("消した中身は 30 日を過ぎると出さない", async () => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    const age = (days: number) =>
      runInDurableObject(notes(), (_, state) => {
        state.storage.sql.exec("UPDATE deleted SET deleted_at = ?", Date.now() - days * 86_400_000);
      });
    await age(29);
    expect((await deleted()).files).toHaveLength(1);
    expect((await call("/v1/deleted/1")).status).toBe(200);
    await age(31);
    expect((await deleted()).files).toEqual([]);
    const res = await call("/v1/deleted/1");
    expect(res.status).toBe(404);
    expect(await res.json()).toEqual({ error: "not-found" });
  });

  it("印を付けられなければ、中身も移さない", async () => {
    await put("a.md", "one", 0);
    await runInDurableObject(notes(), (_, state) => {
      const exec = state.storage.sql.exec.bind(state.storage.sql);
      vi.spyOn(state.storage.sql, "exec").mockImplementation((query: string, ...values: unknown[]) => {
        if (query.startsWith("UPDATE files")) throw new Error("database or disk is full: SQLITE_FULL");
        return exec(query, ...values);
      });
    });
    expect((await del("a.md", 1)).status).toBe(507);
    vi.restoreAllMocks();
    expect((await deleted()).files).toEqual([]);
    expect(await (await call(file("a.md"))).text()).toBe("one");
  });

  it("消した中身の一覧は id の順に 500 件ずつ返す", async () => {
    const empty = await sha256("");
    await runInDurableObject(notes(), async (instance) => {
      for (let i = 0; i < 501; i++) {
        await instance.put(`n${i}.md`, "note", empty, 0, new ArrayBuffer(0), null);
        await instance.remove(`n${i}.md`, 2 * i + 1);
      }
    });
    const first = await deleted();
    expect(first.files.map((f) => f.id)).toEqual(Array.from({ length: 500 }, (_, i) => i + 1));
    expect(first).toMatchObject({ next: 500, more: true });
    const second = await deleted(first.next);
    expect(second.files).toHaveLength(1);
    expect(second).toMatchObject({ next: 501, more: false });
    expect(await deleted(501)).toEqual({ files: [], next: 501, more: false });
  });

  it("since と after が 0 以上の整数でなければ 0 とみなす", async () => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    for (const value of ["Infinity", "1e999", "-1", "1.5", "abc", "9007199254740993"]) {
      expect(await changes(value)).toMatchObject({ rows: [{ seq: 2 }], next: 2 });
      expect(await deleted(value)).toMatchObject({ files: [{ id: 1 }], next: 1 });
    }
    await reset();
    expect(await changes("Infinity")).toEqual({ rows: [], next: 0, more: false });
    expect(await deleted("1e999")).toEqual({ files: [], next: 0, more: false });
  });

  it("ドットの区切りは、たたまずに 400", async () => {
    await put("b.md", "one", 0);
    for (const path of ["a/../b.md", "a/%2E%2E/b.md", "%2e/b.md", "./b.md", "a\\..\\b.md", "../status"]) {
      // Request は作るときに URL をたたむので、届いたままの URL を持たせる
      const request = new Request("https://example.com/", {
        method: "DELETE",
        headers: { Authorization: `Bearer ${KEY}`, "Memoris-Base": "1" },
      });
      Object.defineProperty(request, "url", { value: `https://example.com/v1/files/${path}` });
      const res = await worker.fetch(request, env);
      expect([path, res.status, await res.json()]).toEqual([path, 400, { error: "bad-path" }]);
    }
    expect((await call(file("b.md"))).status).toBe(200);
  });

  it("changes は seq の順に 500 行ずつ返す", async () => {
    const empty = await sha256("");
    await runInDurableObject(notes(), async (instance) => {
      for (let i = 0; i < 501; i++) await instance.put(`n${i}.md`, "note", empty, 0, new ArrayBuffer(0), null);
    });
    const first = await changes();
    expect(first.rows.map((r) => r.seq)).toEqual(Array.from({ length: 500 }, (_, i) => i + 1));
    expect(first).toMatchObject({ next: 500, more: true });
    const second = await changes(first.next);
    expect(second.rows).toHaveLength(1);
    expect(second).toMatchObject({ next: 501, more: false });
    expect(await changes(501)).toEqual({ rows: [], next: 501, more: false });
  });

  it("4,000,000 バイトのメモは入り、1 バイト多いと 413", async () => {
    expect((await put("max.md", "a".repeat(MAX_NOTE_BYTES), 0)).status).toBe(200);
    const res = await put("over.md", "a".repeat(MAX_NOTE_BYTES + 1), 0);
    expect(res.status).toBe(413);
    expect(await res.json()).toEqual({ error: "too-large" });

    // 長さを先に言わない送り方でも断る
    const stream = new ReadableStream({
      start(controller) {
        controller.enqueue(new Uint8Array(MAX_NOTE_BYTES + 1));
        controller.close();
      },
    });
    const chunked = await call(file("over.md"), { method: "PUT", headers: { "Memoris-Base": "0" }, body: stream });
    expect(chunked.status).toBe(413);
  });

  it("保存場所がいっぱいなら 507", async () => {
    await put("a.md", "one", 0);
    await runInDurableObject(notes(), (_, state) => {
      vi.spyOn(state.storage, "transactionSync").mockImplementation(() => {
        throw new Error("database or disk is full: SQLITE_FULL");
      });
    });
    for (const res of [await put("b.md", "two", 0), await del("a.md", 1)]) {
      expect(res.status).toBe(507);
      expect(await res.json()).toEqual({ error: "full" });
      expect(res.headers.get("Memoris-Usage")).not.toBeNull();
    }
  });

  it("消すときは、本文を写さずに参照を移す", async () => {
    await put("a.md", "one", 0);
    const before = await sql<{ id: number }>("SELECT id FROM bodies");
    await del("a.md", 1);
    expect(await sql("SELECT id FROM bodies")).toEqual(before);
    expect(await sql("SELECT body_id AS id FROM deleted")).toEqual(before);
    expect(await sql("SELECT body_id FROM files")).toEqual([{ body_id: null }]);
  });

  it("書き換えた前の本文は残さない", async () => {
    await put("a.md", "one", 0);
    await put("a.md", "two", 1);
    expect(await sql("SELECT COUNT(*) AS n FROM bodies")).toEqual([{ n: 1 }]);
  });

  it("空のメモも読める", async () => {
    await put("a.md", "", 0);
    const res = await call(file("a.md"));
    expect([res.status, await res.text()]).toEqual([200, ""]);
  });

  it("知らない要求は 404", async () => {
    for (const res of [await call("/v1/nothing"), await call("/v1/status", { method: "POST" })]) {
      expect(res.status).toBe(404);
      expect(await res.json()).toEqual({ error: "not-found" });
    }
  });
});
