import { DurableObject } from "cloudflare:workers";
import type { Kind } from "./path";

// Rust のテストがこのファイルを読むので、数はそのまま書く
export const MAX_NOTE_BYTES = 4_000_000;
export const KEEP_DELETED_DAYS = 30;
export const PAGE_ROWS = 500;

declare global {
  namespace Cloudflare {
    interface Env {
      NOTES: DurableObjectNamespace<Notes>;
      IMAGES: R2Bucket;
      MEMORIS_KEY: string;
    }
  }
}

export type Row = { path: string; seq: number; hash: string; size: number; kind: Kind; deleted: boolean };

/** 消した中身の 1 件。`deletedAt` はミリ秒 */
export type Deleted = { id: number; path: string; hash: string; size: number; kind: Kind; deletedAt: number };

/** `Memoris-Usage` の値。「メモのバイト数 画像のバイト数」 */
export type Usage = string;

export type Written =
  | { row: Row; usage: Usage }
  | { error: "stale" | "name-taken" | "not-found" | "full"; row?: Row; usage: Usage };

type Stored = {
  path: string;
  seq: number;
  hash: string;
  size: number;
  kind: Kind;
  deleted_at: number | null;
};

const COLUMNS = "path, seq, hash, size, kind, deleted_at";

const toRow = ({ deleted_at, ...row }: Stored): Row => ({ ...row, deleted: deleted_at !== null });

// 大文字と小文字だけが違うパスは、同じ場所とみなす
const keyOf = (path: string) => path.toLowerCase();

// これより前に消したものは出さない
const keptSince = () => Date.now() - KEEP_DELETED_DAYS * 86_400_000;

// どのメソッドも await を挟まない。検査と書き込みの間に、ほかの要求は入らない
export class Notes extends DurableObject<Cloudflare.Env> {
  private sql: SqlStorage;
  private server: string;

  constructor(ctx: DurableObjectState, env: Cloudflare.Env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`
      CREATE TABLE IF NOT EXISTS files (
        key TEXT PRIMARY KEY,
        path TEXT NOT NULL,
        seq INTEGER NOT NULL UNIQUE,
        hash TEXT NOT NULL,
        size INTEGER NOT NULL,
        kind TEXT NOT NULL,
        deleted_at INTEGER,
        body BLOB
      );
      -- 消した中身。削除 1 回で 1 行。同じ名前で作り直しても残る
      CREATE TABLE IF NOT EXISTS deleted (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        path TEXT NOT NULL,
        hash TEXT NOT NULL,
        size INTEGER NOT NULL,
        kind TEXT NOT NULL,
        deleted_at INTEGER NOT NULL,
        body BLOB
      );
      CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value NOT NULL);
    `);
    this.server = this.meta("server") ?? this.setMeta("server", crypto.randomUUID());
  }

  usage(): Usage {
    // 画像はまだ置けないので 0
    return `${this.sql.databaseSize} 0`;
  }

  status() {
    return { server: this.server, usage: this.usage() };
  }

  changes(since: number) {
    // 続きがあるかを知るために、1 行多く読む
    const found = this.sql
      .exec<Stored>(`SELECT ${COLUMNS} FROM files WHERE seq > ? ORDER BY seq LIMIT ?`, since, PAGE_ROWS + 1)
      .toArray();
    const rows = found.slice(0, PAGE_ROWS).map(toRow);
    return { rows, next: rows.at(-1)?.seq ?? since, more: found.length > PAGE_ROWS, usage: this.usage() };
  }

  read(path: string) {
    const found = this.find(path);
    let file: { seq: number; hash: string; body: ArrayBuffer } | null = null;
    if (found?.path === path && found.deleted_at === null) {
      const { body } = this.sql.exec<{ body: ArrayBuffer }>("SELECT body FROM files WHERE key = ?", keyOf(path)).one();
      file = { seq: found.seq, hash: found.hash, body };
    }
    return { file, usage: this.usage() };
  }

  deletedFiles(after: number) {
    const found = this.sql
      .exec<Deleted>(
        "SELECT id, path, hash, size, kind, deleted_at AS deletedAt FROM deleted WHERE id > ? AND deleted_at > ? ORDER BY id LIMIT ?",
        after,
        keptSince(),
        PAGE_ROWS + 1,
      )
      .toArray();
    const files = found.slice(0, PAGE_ROWS);
    return { files, next: files.at(-1)?.id ?? after, more: found.length > PAGE_ROWS, usage: this.usage() };
  }

  deletedBody(id: number) {
    const found = this.sql
      .exec<{ body: ArrayBuffer | null }>("SELECT body FROM deleted WHERE id = ? AND deleted_at > ?", id, keptSince())
      .toArray()[0];
    return { body: found?.body ?? null, usage: this.usage() };
  }

  put(path: string, kind: Kind, hash: string, base: number, body: ArrayBuffer): Written {
    return this.write(() => {
      const found = this.find(path);
      const live = found?.deleted_at === null;
      if (live && found.path !== path) return { error: "name-taken" };
      // 送り直しを競合にしない
      if (live && found.hash === hash) return { row: toRow(found) };
      // 消した行には、新規（0）としても、その行の続きとしても書ける
      const fresh = base === 0 && !live;
      if (!fresh && base !== found?.seq)
        return found ? { error: "stale", row: toRow(found) } : { error: "not-found" };

      const row: Row = { path, seq: this.nextSeq(), hash, size: body.byteLength, kind, deleted: false };
      this.sql.exec(
        "INSERT OR REPLACE INTO files (key, path, seq, hash, size, kind, deleted_at, body) VALUES (?, ?, ?, ?, ?, ?, NULL, ?)",
        keyOf(path),
        path,
        row.seq,
        hash,
        row.size,
        kind,
        body,
      );
      return { row };
    });
  }

  remove(path: string, base: number): Written {
    return this.write(() => {
      const found = this.find(path);
      if (!found) return { error: "not-found" };
      if (found.deleted_at !== null) return { row: toRow(found) };
      if (base !== found.seq) return { error: "stale", row: toRow(found) };

      const seq = this.nextSeq();
      const now = Date.now();
      // 中身は deleted に移し、files には印だけを残す
      this.sql.exec(
        "INSERT INTO deleted (path, hash, size, kind, deleted_at, body) SELECT path, hash, size, kind, ?, body FROM files WHERE key = ?",
        now,
        keyOf(path),
      );
      this.sql.exec("UPDATE files SET seq = ?, deleted_at = ?, body = NULL WHERE key = ?", seq, now, keyOf(path));
      return { row: { ...toRow(found), seq, deleted: true } };
    });
  }

  /** 途中で失敗したら全部戻し、保存場所がいっぱいなら full にする */
  private write(change: () => { row: Row } | { error: "stale" | "name-taken" | "not-found"; row?: Row }): Written {
    try {
      const result = this.ctx.storage.transactionSync(change);
      return { ...result, usage: this.usage() };
    } catch (e) {
      if (e instanceof Error && e.message.includes("SQLITE_FULL")) return { error: "full", usage: this.usage() };
      throw e;
    }
  }

  private find(path: string): Stored | undefined {
    return this.sql.exec<Stored>(`SELECT ${COLUMNS} FROM files WHERE key = ?`, keyOf(path)).toArray()[0];
  }

  private nextSeq(): number {
    return this.setMeta("seq", (this.meta<number>("seq") ?? 0) + 1);
  }

  private meta<T extends string | number = string>(name: string): T | undefined {
    return this.sql.exec<{ value: T }>("SELECT value FROM meta WHERE name = ?", name).toArray()[0]?.value;
  }

  private setMeta<T extends string | number>(name: string, value: T): T {
    this.sql.exec("INSERT OR REPLACE INTO meta (name, value) VALUES (?, ?)", name, value);
    return value;
  }
}
