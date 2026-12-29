import { runInDurableObject } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";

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
): Promise<Response> {
  return call(file(path), {
    method: "PUT",
    headers: { "Memoris-Base": String(base), "Memoris-Hash": hash ?? (await sha256(body as string | Uint8Array)) },
    body,
  });
}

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
