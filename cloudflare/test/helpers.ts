import { runInDurableObject } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { expect, vi } from "vitest";

export const KEY = "test-key-0123456789abcdef0123456789";

export async function sha256(body: string | Uint8Array): Promise<string> {
  const bytes = typeof body === "string" ? new TextEncoder().encode(body) : body;
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export function call(path: string, init: RequestInit = {}, key: string | null = KEY): Promise<Response> {
  const headers = new Headers(init.headers);
  if (key !== null) headers.set("Authorization", `Bearer ${key}`);
  return exports.default.fetch(`https://example.com${path}`, { ...init, headers });
}

export const file = (path: string) => `/v1/files/${path.split("/").map(encodeURIComponent).join("/")}`;

export async function put(
  path: string,
  body: string | Uint8Array | ReadableStream,
  base: number,
  hash?: string,
  headers: Record<string, string> = {},
): Promise<Response> {
  return call(file(path), {
    method: "PUT",
    headers: {
      "Memoris-Base": String(base),
      "Memoris-Hash": hash ?? (await sha256(body as string | Uint8Array)),
      ...headers,
    },
    body,
  });
}

/** 端末での更新日時を付けた PUT */
export const putAt = (path: string, body: string, base: number, modified: string | number) =>
  put(path, body, base, undefined, { "Memoris-Modified": String(modified) });

export const del = (path: string, base: number) =>
  call(file(path), { method: "DELETE", headers: { "Memoris-Base": String(base) } });

export const notes = () => env.NOTES.get(env.NOTES.idFromName("notes"));

export const sql = <T extends Record<string, SqlStorageValue>>(query: string, ...values: unknown[]) =>
  runInDurableObject(notes(), (_, state) => state.storage.sql.exec<T>(query, ...values).toArray());

export const DAY = 86_400_000;

// 画像に .text() を使うと警告が出るので、バイトから読む
export const text = async (res: Response) => new TextDecoder().decode(await res.arrayBuffer());

/** メモの合計の上限を、今の大きさから `room` バイト先にする。先の大きさを返す */
export const leaveRoom = (room: number) =>
  runInDurableObject(notes(), (instance, state) => (instance["maxNotesTotal"] = state.storage.sql.databaseSize + room));

/** 要求 1 回で Durable Object が読み書きする行の数。alarm の分は入らない */
export async function rows(request: () => Promise<Response>): Promise<{ read: number; written: number }> {
  const cursors: { rowsRead: number; rowsWritten: number }[] = [];
  const spy = await runInDurableObject(notes(), (_, state) => {
    const exec = state.storage.sql.exec.bind(state.storage.sql);
    return vi.spyOn(state.storage.sql, "exec").mockImplementation((query: string, ...values: unknown[]) => {
      const cursor = exec(query, ...values);
      cursors.push(cursor);
      return cursor;
    });
  });
  const res = await request();
  expect(res.status).toBe(200);
  await res.arrayBuffer();
  spy.mockRestore();
  const sum = (count: (cursor: (typeof cursors)[0]) => number) => cursors.reduce((n, cursor) => n + count(cursor), 0);
  return { read: sum((cursor) => cursor.rowsRead), written: sum((cursor) => cursor.rowsWritten) };
}
