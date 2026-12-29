import { imageType, kindOf, normalizePath } from "./path";
import { MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Notes, sha256, type Usage, type Written } from "./store";

export { Notes };

const MIN_KEY_CHARS = 32;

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
} as const;

function reply(body: BodyInit, usage: Usage | null, init: ResponseInit = {}): Response {
  const headers = new Headers(init.headers);
  headers.set("Memoris-Api", "1");
  if (usage) headers.set("Memoris-Usage", usage);
  return new Response(body, { ...init, headers });
}

const json = (value: unknown, usage: Usage | null, status = 200) =>
  reply(JSON.stringify(value), usage, { status, headers: { "Content-Type": "application/json" } });

const failure = (error: keyof typeof STATUS, usage: Usage | null, row?: unknown) =>
  json({ error, row }, usage, STATUS[error]);

const written = (result: Written) =>
  "error" in result ? failure(result.error, result.usage, result.row) : json(result.row, result.usage);

// 長さの違いも漏れないように、SHA-256 どうしを一定時間で比べる
async function authorized(header: string | null, key: string): Promise<boolean> {
  const encoder = new TextEncoder();
  const [given, expected] = await Promise.all(
    [header ?? "", `Bearer ${key}`].map((value) => sha256(encoder.encode(value))),
  );
  return crypto.subtle.timingSafeEqual(given, expected);
}

/** メモの中身はそのまま返し、画像（body が null）は R2 から読む */
async function content(
  env: Cloudflare.Env,
  { path, hash, body }: { path: string; hash: string; body: ArrayBuffer | null },
  usage: Usage,
  headers: Record<string, string> = {},
): Promise<Response> {
  const data = body ?? (await env.IMAGES.get(hash))?.body;
  if (!data) return failure("not-found", usage);
  const type = imageType(path) ?? "text/markdown; charset=utf-8";
  return reply(data, usage, { headers: { "Content-Type": type, ...headers } });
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

export default {
  async fetch(request: Request, env: Cloudflare.Env): Promise<Response> {
    if ((env.MEMORIS_KEY?.length ?? 0) < MIN_KEY_CHARS) return failure("misconfigured", null);
    if (!(await authorized(request.headers.get("Authorization"), env.MEMORIS_KEY))) return failure("unauthorized", null);

    const notes = env.NOTES.get(env.NOTES.idFromName("notes"));
    // new URL は a/../b をたたむので、パスは届いたままの文字列から取る
    const pathname = /^[^:]+:\/\/[^/]*([^?#]*)/.exec(request.url)?.[1] ?? "";
    const query = new URL(request.url).searchParams;
    const route = `${request.method} ${pathname}`;

    if (route === "GET /v1/status") {
      const { server, usage } = await notes.status();
      return json({ server, api: 1 }, usage);
    }
    if (route === "GET /v1/changes") {
      const { usage, ...page } = await notes.changes(position(query.get("since")));
      return json(page, usage);
    }
    if (route === "GET /v1/deleted") {
      const { usage, ...page } = await notes.deletedFiles(position(query.get("after")));
      return json(page, usage);
    }
    const id = /^GET \/v1\/deleted\/(\d+)$/.exec(route)?.[1];
    if (id !== undefined) {
      const { file, usage } = await notes.deletedBody(Number(id));
      return file ? content(env, file, usage) : failure("not-found", usage);
    }

    const encoded = /^\/v1\/files\/(.*)$/.exec(pathname)?.[1];
    if (encoded === undefined || !["GET", "PUT", "DELETE"].includes(request.method))
      return failure("not-found", await notes.usage());
    const path = filePath(encoded);
    const kind = path === null ? null : kindOf(path);
    if (path === null || kind === null) return failure("bad-path", await notes.usage());

    if (request.method === "GET") {
      const { file, usage } = await notes.read(path);
      if (!file) return failure("not-found", usage);
      return content(env, { ...file, path }, usage, { "Memoris-Seq": String(file.seq), "Memoris-Hash": file.hash });
    }

    // base がない、数でないときは、どの seq とも合わない値にする
    const base = Number(request.headers.get("Memoris-Base") || -1);
    if (request.method === "DELETE") return written(await notes.remove(path, base));

    const max = kind === "note" ? MAX_NOTE_BYTES : MAX_IMAGE_BYTES;
    const length = request.headers.get("Content-Length");
    // 大きすぎるものは、読む前に断る
    if (Number(length) > max) return failure("too-large", await notes.usage());
    const hash = request.headers.get("Memoris-Hash") ?? "";
    const modified = modifiedTime(request.headers.get("Memoris-Modified"));

    if (kind === "note") {
      const body = await request.arrayBuffer();
      if (body.byteLength > max) return failure("too-large", await notes.usage());
      return written(await notes.put(path, kind, hash, base, body, modified));
    }

    if (!/^[0-9a-f]{64}$/.test(hash)) return failure("bad-hash", await notes.usage());
    // 画像はハッシュを計算せず、そのまま R2 に流して確かめてもらう。
    // 長さの分からない送り方（chunked）は、大きさを知るために読み込む
    const body = length === null ? await request.arrayBuffer() : request.body;
    const size = body instanceof ArrayBuffer ? body.byteLength : Number(length);
    if (size > max) return failure("too-large", await notes.usage());

    // 上限を確かめて場所を取り、R2 に置いてから、行を書く
    const reserved = await notes.reserve(hash, size);
    if (reserved.error) return failure(reserved.error, reserved.usage);
    let stored: R2Object;
    try {
      stored = await env.IMAGES.put(hash, body, { sha256: hash });
    } catch (e) {
      // 10037 は BadDigest。残った予約は片付けで消える
      if (e instanceof Error && e.message.includes("(10037)")) return failure("bad-hash", await notes.usage());
      throw e;
    }
    return written(await notes.putImage(path, hash, stored.size, base, modified));
  },
} satisfies ExportedHandler<Cloudflare.Env>;
