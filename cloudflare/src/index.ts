import { contentType, kindOf, normalizePath } from "./path";
import { LIMITS, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Notes, type Server, sha256, type Written } from "./store";

export { Notes };

const MIN_KEY_CHARS = 32;

/**
 * `Memoris-Api` の値。`/v1` の間は、ずっと `1` のまま。
 * できることを足したら、`/v1/status` の `api` で伝える。こちらは増えるだけで、前の数でできたことは変えない。
 * アプリは、答えの知らない項目を無視する。
 */
const API = "1";
const ABILITIES = 1;

const STATUS = {
  "bad-path": 400,
  "bad-hash": 400,
  "not-found": 404,
  stale: 409,
  "name-taken": 409,
  "too-large": 413,
  full: 507,
  unauthorized: 401,
  misconfigured: 500,
  "daily-limit": 429,
} as const;

/**
 * 無料プランの 1 日の上限に達すると、Durable Object を呼んだところで、この言葉の Error になる。
 * Cloudflare の文書に言葉までは書かれていないので、合わなければ、ほかの失敗と同じに扱う。
 */
const DAILY_LIMIT =
  /Exceeded allowed (rows read|rows written|rows read or written|duration|volume of requests) in Durable Objects free tier/;

function reply(body: BodyInit, server: Server | null, init: ResponseInit = {}): Response {
  const headers = new Headers(init.headers);
  headers.set("Memoris-Api", API);
  if (server) {
    headers.set("Memoris-Server", server.id);
    headers.set("Memoris-Usage", server.usage);
  }
  return new Response(body, { ...init, headers });
}

const json = (value: unknown, server: Server | null, status = 200) =>
  reply(JSON.stringify(value), server, { status, headers: { "Content-Type": "application/json" } });

const failure = (error: keyof typeof STATUS, server: Server | null, row?: unknown) =>
  json({ error, row }, server, STATUS[error]);

const written = (result: Written) =>
  "error" in result ? failure(result.error, result.server, result.row) : json(result.row, result.server);

// 長さの違いも漏れないように、SHA-256 どうしを一定時間で比べる
async function authorized(header: string | null, key: string): Promise<boolean> {
  const encoder = new TextEncoder();
  const [given, expected] = await Promise.all(
    [header ?? "", `Bearer ${key}`].map((value) => sha256(encoder.encode(value))),
  );
  return crypto.subtle.timingSafeEqual(given, expected);
}

/** メモの中身はそのまま返し、ほか（body が null）は R2 から読む */
async function content(
  env: Cloudflare.Env,
  { path, hash, body }: { path: string; hash: string; body: ArrayBuffer | null },
  server: Server,
  headers: Record<string, string> = {},
): Promise<Response> {
  const data = body ?? (await env.IMAGES.get(hash))?.body;
  if (!data) return failure("not-found", server);
  return reply(data, server, {
    headers: { "Content-Type": contentType(path), "X-Content-Type-Options": "nosniff", ...headers },
  });
}

// since と after。0 以上の整数でないもの（大きすぎるものも）は、最初からにする
function position(value: string | null): number {
  const n = Number(value);
  return Number.isSafeInteger(n) && n >= 0 ? n : 0;
}

/** 端末での更新日時（`Memoris-Modified`）。1970 年からのミリ秒でなければ null にし、そのために断ることはしない */
function modifiedTime(value: string | null): number | null {
  const n = Number(value);
  return /^\d+$/.test(value ?? "") && Number.isSafeInteger(n) ? n : null;
}

function filePath(encoded: string): string | null {
  try {
    const parts = encoded.split("/").map(decodeURIComponent);
    // %2F で区切りを作らせない
    return parts.some((part) => part.includes("/")) ? null : normalizePath(parts.join("/"));
  } catch {
    return null;
  }
}

async function answer(request: Request, env: Cloudflare.Env): Promise<Response> {
  if ((env.MEMORIS_KEY?.length ?? 0) < MIN_KEY_CHARS) return failure("misconfigured", null);
  if (!(await authorized(request.headers.get("Authorization"), env.MEMORIS_KEY))) return failure("unauthorized", null);

  const notes = env.NOTES.get(env.NOTES.idFromName("notes"));
  // new URL は a/../b をたたむので、パスは届いたままの文字列から取る
  const pathname = /^[^:]+:\/\/[^/]*([^?#]*)/.exec(request.url)?.[1] ?? "";
  const query = new URL(request.url).searchParams;
  const route = `${request.method} ${pathname}`;

  if (route === "GET /v1/status") {
    const server = await notes.server();
    return json({ server: server.id, api: ABILITIES, limits: LIMITS }, server);
  }
  if (route === "GET /v1/changes") {
    const { server, ...page } = await notes.changes(position(query.get("since")));
    return json(page, server);
  }
  if (route === "GET /v1/deleted") {
    const { server, ...page } = await notes.deletedFiles(position(query.get("after")));
    return json(page, server);
  }
  const id = /^GET \/v1\/deleted\/(\d+)$/.exec(route)?.[1];
  if (id !== undefined) {
    const { file, server } = await notes.deletedBody(Number(id));
    return file ? content(env, file, server) : failure("not-found", server);
  }

  const encoded = /^\/v1\/files\/(.*)$/.exec(pathname)?.[1];
  if (encoded === undefined || !["GET", "PUT", "DELETE"].includes(request.method))
    return failure("not-found", await notes.server());
  const path = filePath(encoded);
  if (path === null) return failure("bad-path", await notes.server());

  if (request.method === "GET") {
    const { file, server } = await notes.read(path);
    if (!file) return failure("not-found", server);
    return content(env, { ...file, path }, server, {
      "Memoris-Seq": String(file.seq),
      "Memoris-Hash": file.hash,
      "Memoris-Modified": String(file.modified),
    });
  }

  // base がない、数でないときは、どの seq とも合わない値にする
  const base = Number(request.headers.get("Memoris-Base") || -1);
  if (request.method === "DELETE") return written(await notes.remove(path, base));

  const kind = kindOf(path);
  const max = kind === "note" ? MAX_NOTE_BYTES : MAX_IMAGE_BYTES;
  const length = request.headers.get("Content-Length");
  // 大きすぎるものは、読む前に断る
  if (Number(length) > max) return failure("too-large", await notes.server());
  const hash = request.headers.get("Memoris-Hash") ?? "";
  const modified = modifiedTime(request.headers.get("Memoris-Modified"));

  if (kind === "note") {
    const body = await request.arrayBuffer();
    if (body.byteLength > max) return failure("too-large", await notes.server());
    return written(await notes.put(path, kind, hash, base, body, modified));
  }

  if (!/^[0-9a-f]{64}$/.test(hash)) return failure("bad-hash", await notes.server());
  // 画像はハッシュを計算せず、そのまま R2 に流して確かめてもらう。
  // 長さの分からない送り方（chunked）は、大きさを知るために読み込む
  const body = length === null ? await request.arrayBuffer() : request.body;
  const size = body instanceof ArrayBuffer ? body.byteLength : Number(length);
  if (size > max) return failure("too-large", await notes.server());

  // 上限を確かめて場所を取り、R2 に置いてから、行を書く
  const reserved = await notes.reserve(hash, size);
  if (reserved.error) return failure(reserved.error, reserved.server);
  let stored: R2Object;
  try {
    stored = await env.IMAGES.put(hash, body, { sha256: hash });
  } catch (e) {
    // 10037 は BadDigest。残った予約は片付けで消える
    if (e instanceof Error && e.message.includes("(10037)")) return failure("bad-hash", await notes.server());
    throw e;
  }
  return written(await notes.putImage(path, hash, stored.size, base, modified));
}

export default {
  async fetch(request: Request, env: Cloudflare.Env): Promise<Response> {
    try {
      return await answer(request, env);
    } catch (e) {
      // 書いた後に投げられることもある。変えていないとは言えない
      if (e instanceof Error && DAILY_LIMIT.test(e.message)) return failure("daily-limit", null);
      throw e;
    }
  },
} satisfies ExportedHandler<Cloudflare.Env>;
