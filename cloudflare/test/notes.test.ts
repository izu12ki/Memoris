import { reset, runInDurableObject } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import worker from "../src/index";
import { MAX_NOTE_BYTES, type Row } from "../src/store";

const KEY = "test-key-0123456789abcdef0123456789";

afterEach(async () => {
  vi.restoreAllMocks();
  await reset();
});

async function sha256(body: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(body));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function call(path: string, init: RequestInit = {}, key: string | null = KEY): Promise<Response> {
  const headers = new Headers(init.headers);
  if (key !== null) headers.set("Authorization", `Bearer ${key}`);
  return exports.default.fetch(`https://example.com${path}`, { ...init, headers });
}

const file = (path: string) => `/v1/files/${path.split("/").map(encodeURIComponent).join("/")}`;

async function put(path: string, body: string, base: number, hash?: string): Promise<Response> {
  return call(file(path), {
    method: "PUT",
    headers: { "Memoris-Base": String(base), "Memoris-Hash": hash ?? (await sha256(body)) },
    body,
  });
}

const del = (path: string, base: number) =>
  call(file(path), { method: "DELETE", headers: { "Memoris-Base": String(base) } });

async function changes(since = 0): Promise<{ rows: Row[]; next: number; more: boolean }> {
  return (await call(`/v1/changes?since=${since}`)).json();
}

const notes = () => env.NOTES.get(env.NOTES.idFromName("notes"));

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
    expect(body).toEqual({ server: expect.stringMatching(/^[0-9a-f-]{36}$/), api: 1 });
    expect(first.headers.get("Memoris-Api")).toBe("1");
    expect(first.headers.get("Memoris-Usage")).toMatch(/^[1-9]\d* 0$/);
    expect(await (await call("/v1/status")).json()).toEqual(body);
  });

  it("新規の PUT は seq 1 で、GET は同じ中身", async () => {
    const res = await put("daily/が メモ#1?.md", "本文", 0);
    expect(res.status).toBe(200);
    const hash = await sha256("本文");
    expect(await res.json()).toEqual({ path: "daily/が メモ#1?.md", seq: 1, hash, size: 6, kind: "note", deleted: false });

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

  it("使えないパスは 400", async () => {
    for (const path of ["/v1/files/.git/a.md", "/v1/files/a%2Fb.md", "/v1/files/a%5Cb.md", "/v1/files/a%00.md", "/v1/files/%FF.md", "/v1/files/a.txt", "/v1/files/"]) {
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

  it("大文字小文字だけ違うパスは 409 name-taken", async () => {
    await put("a.md", "one", 0);
    for (const body of ["one", "two"]) {
      const res = await put("A.md", body, 0);
      expect(res.status).toBe(409);
      expect(await res.json()).toEqual({ error: "name-taken" });
    }
    expect((await call(file("A.md"))).status).toBe(404);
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
    const row = { path: "a.md", seq: 2, hash: await sha256("one"), size: 3, kind: "note", deleted: true };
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

  it("消した後の GET は 404、?deleted=1 は 30 日の間だけ中身", async () => {
    await put("a.md", "one", 0);
    await del("a.md", 1);
    expect((await call(file("a.md"))).status).toBe(404);
    expect(await (await call(`${file("a.md")}?deleted=1`)).text()).toBe("one");

    await runInDurableObject(notes(), (_, state) => {
      state.storage.sql.exec("UPDATE files SET deleted_at = ?", Date.now() - 31 * 86_400_000);
    });
    expect((await call(`${file("a.md")}?deleted=1`)).status).toBe(404);
  });

  it("changes は seq の順に 500 行ずつ返す", async () => {
    await runInDurableObject(notes(), (instance) => {
      for (let i = 0; i < 501; i++) instance.put(`n${i}.md`, "note", "h", 0, new ArrayBuffer(0));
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

  it("画像の PUT はまだ使えない", async () => {
    const res = await put("a.png", "png", 0);
    expect(res.status).toBe(501);
    expect(await res.json()).toEqual({ error: "not-ready" });
  });

  it("知らない要求は 404", async () => {
    for (const res of [await call("/v1/nothing"), await call("/v1/status", { method: "POST" })]) {
      expect(res.status).toBe(404);
      expect(await res.json()).toEqual({ error: "not-found" });
    }
  });
});
