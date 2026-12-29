import { DurableObject } from "cloudflare:workers";
import type { Kind } from "./path";

// Rust のテストがこのファイルを読むので、数はそのまま書く
export const MAX_NOTE_BYTES = 4_000_000;
export const MAX_IMAGE_BYTES = 25_000_000;
/**
 * データベースの大きさの上限。無料プランの 1 GB に達すると、Cloudflare は INSERT と UPDATE を断る。
 * 削除も行を書くので、その分を残して手前で止める。
 */
export const MAX_NOTES_TOTAL_BYTES = 950_000_000;
export const MAX_IMAGES_TOTAL_BYTES = 9_500_000_000;
/** どの行も使わない画像を、置いてから残す日数。PUT の途中の画像を消さないため */
export const KEEP_UNUSED_DAYS = 1;
export const CLEANUP_EVERY_DAYS = 1;
export const KEEP_DELETED_DAYS = 30;
export const PAGE_ROWS = 500;

/** `/v1/status` で伝える上限。Memoris の持つ数と違っていても、使う人に正しく言えるように */
export const LIMITS = {
  noteBytes: MAX_NOTE_BYTES,
  fileBytes: MAX_IMAGE_BYTES,
  notesTotalBytes: MAX_NOTES_TOTAL_BYTES,
  filesTotalBytes: MAX_IMAGES_TOTAL_BYTES,
  keepDeletedDays: KEEP_DELETED_DAYS,
};

declare global {
  namespace Cloudflare {
    interface Env {
      NOTES: DurableObjectNamespace<Notes>;
      IMAGES: R2Bucket;
      MEMORIS_KEY: string;
    }
  }
}

/** `modified` は中身の更新日時で、1970 年からのミリ秒。未来のこともある */
export type Row = {
  path: string;
  seq: number;
  hash: string;
  size: number;
  kind: Kind;
  modified: number;
  deleted: boolean;
};

/** 消した中身の 1 件。`deletedAt` もミリ秒 */
export type Deleted = {
  id: number;
  path: string;
  hash: string;
  size: number;
  kind: Kind;
  modified: number;
  deletedAt: number;
};

/** どの答えにも付けること。`usage` は `Memoris-Usage` の値で、「メモのバイト数 画像のバイト数」 */
export type Server = { id: string; usage: string };

export type Written =
  | { row: Row; server: Server }
  | { error: "bad-hash" | "stale" | "name-taken" | "not-found" | "full"; row?: Row; server: Server };

export type Reserved = { server: Server; error?: "full" };

type Stored = {
  path: string;
  seq: number;
  hash: string;
  size: number;
  kind: Kind;
  modified: number;
  deleted_at: number | null;
};

const COLUMNS = "path, seq, hash, size, kind, modified, deleted_at";

const toRow = ({ deleted_at, ...row }: Stored): Row => ({ ...row, deleted: deleted_at !== null });

const DAY_MS = 86_400_000;

// R2 の delete に一度に渡せる数
const R2_DELETE_KEYS = 1000;

// どの行も（消した中身も）使っていない画像。? より後に置いたものは除く
const UNUSED_BLOBS = `SELECT hash FROM blobs WHERE added_at <= ?
  AND NOT EXISTS (SELECT 1 FROM files WHERE files.hash = blobs.hash AND kind = 'image' AND deleted_at IS NULL)
  AND NOT EXISTS (SELECT 1 FROM deleted WHERE deleted.hash = blobs.hash AND kind = 'image')`;

export const sha256 = (data: BufferSource) => crypto.subtle.digest("SHA-256", data);

const hex = (bytes: ArrayBuffer) => [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");

// 大文字と小文字だけが違うパスは、同じ場所とみなす
const keyOf = (path: string) => path.toLowerCase();

// これより前に消したものは出さない
const keptSince = () => Date.now() - KEEP_DELETED_DAYS * DAY_MS;

// 検査と書き込みは transactionSync の中で行い、間に await を挟まない。ほかの要求は入らない
export class Notes extends DurableObject<Cloudflare.Env> {
  private sql: SqlStorage;
  private id: string;
  // テストで小さくする
  private maxNotesTotal = MAX_NOTES_TOTAL_BYTES;
  // R2 から消している間だけある。その間は画像を予約させない
  private deleting: Promise<void> | null = null;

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
        modified INTEGER NOT NULL,
        deleted_at INTEGER,
        body_id INTEGER
      );
      -- メモの本文。削除では写さず、body_id を deleted に移すだけにする
      CREATE TABLE IF NOT EXISTS bodies (id INTEGER PRIMARY KEY, body BLOB NOT NULL);
      -- R2 に置いた（置こうとしている）画像。R2 のキーは hash。
      -- stored は R2 が中身を確かめたもの。それまでの size は、送る側が言った大きさ
      CREATE TABLE IF NOT EXISTS blobs (
        hash TEXT PRIMARY KEY,
        size INTEGER NOT NULL,
        stored INTEGER NOT NULL DEFAULT 0,
        added_at INTEGER NOT NULL
      );
      -- 消した中身。削除 1 回で 1 行。同じ名前で作り直しても残る
      CREATE TABLE IF NOT EXISTS deleted (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        path TEXT NOT NULL,
        hash TEXT NOT NULL,
        size INTEGER NOT NULL,
        kind TEXT NOT NULL,
        modified INTEGER NOT NULL,
        deleted_at INTEGER NOT NULL,
        body_id INTEGER
      );
      CREATE INDEX IF NOT EXISTS files_hash ON files (hash);
      CREATE INDEX IF NOT EXISTS deleted_hash ON deleted (hash);
      CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value NOT NULL);
      -- 画像の合計。無料プランは読む行の数に上限があるので、要求のたびに数えない。
      -- blobs の変更と同じ処理の中で、トリガーが合わせる（取り消しや失敗でもずれない）
      INSERT OR IGNORE INTO meta (name, value) VALUES ('image_bytes', 0);
      CREATE TRIGGER IF NOT EXISTS blobs_added AFTER INSERT ON blobs BEGIN
        UPDATE meta SET value = value + NEW.size WHERE name = 'image_bytes';
      END;
      CREATE TRIGGER IF NOT EXISTS blobs_resized AFTER UPDATE OF size ON blobs BEGIN
        UPDATE meta SET value = value + NEW.size - OLD.size WHERE name = 'image_bytes';
      END;
      CREATE TRIGGER IF NOT EXISTS blobs_removed AFTER DELETE ON blobs BEGIN
        UPDATE meta SET value = value - OLD.size WHERE name = 'image_bytes';
      END;
    `);
    this.id = this.meta("server") ?? this.setMeta("server", crypto.randomUUID());
  }

  server(): Server {
    return { id: this.id, usage: `${this.sql.databaseSize} ${this.imageBytes()}` };
  }

  changes(since: number) {
    // 続きがあるかを知るために、1 行多く読む
    const found = this.sql
      .exec<Stored>(`SELECT ${COLUMNS} FROM files WHERE seq > ? ORDER BY seq LIMIT ?`, since, PAGE_ROWS + 1)
      .toArray();
    const rows = found.slice(0, PAGE_ROWS).map(toRow);
    return { rows, next: rows.at(-1)?.seq ?? since, more: found.length > PAGE_ROWS, server: this.server() };
  }

  /** 画像の body は null。中身は R2 にある */
  read(path: string) {
    const found = this.find(path);
    let file: { seq: number; hash: string; kind: Kind; modified: number; body: ArrayBuffer | null } | null = null;
    if (found?.path === path && found.deleted_at === null) {
      const { seq, hash, kind, modified } = found;
      const body =
        this.sql
          .exec<{ body: ArrayBuffer }>(
            "SELECT bodies.body FROM files JOIN bodies ON bodies.id = files.body_id WHERE key = ?",
            keyOf(path),
          )
          .toArray()[0]?.body ?? null;
      file = { seq, hash, kind, modified, body };
    }
    return { file, server: this.server() };
  }

  deletedFiles(after: number) {
    const found = this.sql
      .exec<Deleted>(
        "SELECT id, path, hash, size, kind, modified, deleted_at AS deletedAt FROM deleted WHERE id > ? AND deleted_at > ? ORDER BY id LIMIT ?",
        after,
        keptSince(),
        PAGE_ROWS + 1,
      )
      .toArray();
    const files = found.slice(0, PAGE_ROWS);
    return { files, next: files.at(-1)?.id ?? after, more: found.length > PAGE_ROWS, server: this.server() };
  }

  deletedBody(id: number) {
    const file =
      this.sql
        .exec<{ path: string; hash: string; kind: Kind; body: ArrayBuffer | null }>(
          `SELECT path, hash, kind, bodies.body FROM deleted LEFT JOIN bodies ON bodies.id = deleted.body_id
           WHERE deleted.id = ? AND deleted_at > ?`,
          id,
          keptSince(),
        )
        .toArray()[0] ?? null;
    return { file, server: this.server() };
  }

  /** 大きな本文のハッシュは Worker の CPU 時間（無料プランは 10 ms）に収まらないので、ここで確かめる */
  async put(
    path: string,
    kind: "note",
    hash: string,
    base: number,
    body: ArrayBuffer,
    modified: number | null,
  ): Promise<Written> {
    // この await の間はほかの要求が入る。base の確認と書き込みは、この後にまとめて行う
    if (hex(await sha256(body)) !== hash) return { error: "bad-hash", server: this.server() };
    return this.write(() =>
      this.save(path, kind, hash, body.byteLength, base, modified, () =>
        this.sql.exec<{ id: number }>("INSERT INTO bodies (body) VALUES (?) RETURNING id", body).one().id,
      ),
    );
  }

  /** 画像を R2 に置く前に呼ぶ。合計の上限を確かめて、場所を取る */
  async reserve(hash: string, size: number): Promise<Reserved> {
    // 消している最中の R2 に書くと、後から消されることがある
    while (this.deleting) await this.deleting;
    const result = this.write<object, "full">(() => {
      const known = this.sql
        .exec<{ size: number; stored: number }>("SELECT size, stored FROM blobs WHERE hash = ?", hash)
        .toArray()[0];
      // 確かめた大きさは変えない。確かめる前は、大きいほうで場所を取る
      const reserved = known?.stored ? known.size : Math.max(size, known?.size ?? 0);
      const added = reserved - (known?.size ?? 0);
      if (added > 0 && this.imageBytes() + added > MAX_IMAGES_TOTAL_BYTES) return { error: "full" };
      if (!known && this.passesLimit(0)) return { error: "full" };
      this.sql.exec(
        `INSERT INTO blobs (hash, size, added_at) VALUES (?, ?, ?)
         ON CONFLICT (hash) DO UPDATE SET size = excluded.size, added_at = excluded.added_at`,
        hash,
        reserved,
        Date.now(),
      );
      return {};
    });
    await this.schedule();
    return result;
  }

  /** R2 に置いた後に、行を書く。size は R2 が返した大きさ */
  async putImage(
    path: string,
    hash: string,
    size: number,
    base: number,
    modified: number | null,
  ): Promise<Written> {
    const result = this.write(() => {
      // 予約から 1 日を超えると、片付けられていることがある。ない中身の行は作らない
      if (this.sql.exec("SELECT 1 FROM blobs WHERE hash = ?", hash).toArray().length === 0)
        throw new Error("the reserved picture is gone");
      this.sql.exec("UPDATE blobs SET size = ?, stored = 1 WHERE hash = ?", size, hash);
      return this.save(path, "image", hash, size, base, modified, () => null);
    });
    // 書き換えた前の画像や、拒んだ画像が残る
    await this.schedule();
    return result;
  }

  async remove(path: string, base: number): Promise<Written> {
    const result = this.write<{ row: Row }, "stale" | "not-found">(() => {
      const found = this.find(path);
      if (!found) return { error: "not-found" };
      if (found.deleted_at !== null) return { row: toRow(found) };
      if (base !== found.seq) return { error: "stale", row: toRow(found) };

      const seq = this.nextSeq();
      const now = Date.now();
      // 中身の参照を deleted に移し、files には印だけを残す
      this.sql.exec(
        `INSERT INTO deleted (path, hash, size, kind, modified, deleted_at, body_id)
         SELECT path, hash, size, kind, modified, ?, body_id FROM files WHERE key = ?`,
        now,
        keyOf(path),
      );
      this.sql.exec("UPDATE files SET seq = ?, deleted_at = ?, body_id = NULL WHERE key = ?", seq, now, keyOf(path));
      return { row: { ...toRow(found), seq, deleted: true } };
    });
    await this.schedule();
    return result;
  }

  /** 30 日を過ぎた消した中身と、使っていない画像を消す */
  async alarm(): Promise<void> {
    this.ctx.storage.transactionSync(() => {
      const until = keptSince();
      this.sql.exec("DELETE FROM bodies WHERE id IN (SELECT body_id FROM deleted WHERE deleted_at <= ?)", until);
      this.sql.exec("DELETE FROM deleted WHERE deleted_at <= ?", until);
    });
    const unused = this.sql
      .exec<{ hash: string }>(UNUSED_BLOBS, Date.now() - KEEP_UNUSED_DAYS * DAY_MS)
      .toArray()
      .map(({ hash }) => hash);
    if (unused.length > 0) {
      this.deleting = this.deleteBlobs(unused);
      try {
        await this.deleting;
      } finally {
        this.deleting = null;
      }
    }
    // 消した中身か、使っていない画像が残っていれば、次の回を入れる。全部を読むので、ここでだけ調べる
    const pending = this.sql
      .exec(`SELECT 1 WHERE EXISTS (SELECT 1 FROM deleted) OR EXISTS (${UNUSED_BLOBS})`, Number.MAX_SAFE_INTEGER)
      .toArray();
    if (pending.length > 0) await this.schedule();
  }

  /** R2 で消せたものだけ、行も消す。失敗したら残して、次の回にやり直す */
  private async deleteBlobs(hashes: string[]): Promise<void> {
    try {
      for (let i = 0; i < hashes.length; i += R2_DELETE_KEYS) {
        const batch = hashes.slice(i, i + R2_DELETE_KEYS);
        await this.env.IMAGES.delete(batch);
        for (const hash of batch) this.sql.exec("DELETE FROM blobs WHERE hash = ?", hash);
      }
    } catch (e) {
      // 投げると alarm の再試行は 6 回で終わるので、次の回に任せる
      console.error("cleanup failed", e);
    }
  }

  /**
   * alarm がなければ、次の回を入れる。要求のたびに呼ぶので、表は読まない。
   * 片付けるものがなかったときは、その回で終わる
   */
  private async schedule(): Promise<void> {
    if ((await this.ctx.storage.getAlarm()) !== null) return;
    await this.ctx.storage.setAlarm(Date.now() + CLEANUP_EVERY_DAYS * DAY_MS);
  }

  private save(
    path: string,
    kind: Kind,
    hash: string,
    size: number,
    base: number,
    // 送る側の更新日時。なければ、今にする
    modified: number | null,
    // 書くと決まってから本文を入れる
    addBody: () => number | null,
  ): { row: Row } | { error: "stale" | "name-taken" | "not-found" | "full"; row?: Row } {
    const found = this.find(path);
    const live = found?.deleted_at === null;
    const renamed = live && found.path !== path;
    // 今の行を知っている端末だけが、大文字と小文字を変えられる
    if (renamed && base !== found.seq) return { error: "name-taken" };
    // 送り直しを競合にしない
    if (live && !renamed && found.hash === hash) return { row: toRow(found) };
    // 消した行には、新規（0）としても、その行の続きとしても書ける
    const fresh = base === 0 && !live;
    if (!fresh && base !== found?.seq) return found ? { error: "stale", row: toRow(found) } : { error: "not-found" };
    // 大文字と小文字だけの変更では、中身が増えない
    const isNew = !(renamed && found.hash === hash);
    const added = kind === "note" ? size - (live ? found.size : 0) : 0;
    // 上限を超えていても、増えない書き換えは断らない。短くすることが、空きを作る方法でもあるため
    if (isNew && !(live && added <= 0) && this.passesLimit(added)) return { error: "full" };

    const time = isNew ? (modified ?? Date.now()) : found.modified;
    const row: Row = { path, seq: this.nextSeq(), hash, size, kind, modified: time, deleted: false };
    this.sql.exec("DELETE FROM bodies WHERE id = (SELECT body_id FROM files WHERE key = ?)", keyOf(path));
    // 行があれば書き換える。INSERT OR REPLACE は、索引まで入れ直して、書く行が増える
    this.sql.exec(
      `INSERT INTO files (key, path, seq, hash, size, kind, modified, deleted_at, body_id)
       VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?)
       ON CONFLICT (key) DO UPDATE SET path = excluded.path, seq = excluded.seq, hash = excluded.hash,
         size = excluded.size, kind = excluded.kind, modified = excluded.modified, deleted_at = NULL, body_id = excluded.body_id`,
      keyOf(path),
      path,
      row.seq,
      hash,
      size,
      kind,
      time,
      addBody(),
    );
    return { row };
  }

  /** 途中で失敗したら全部戻し、保存場所がいっぱいなら full にする */
  private write<T extends object, E extends string>(
    change: () => T | { error: E; row?: Row },
  ): (T | { error: E | "full"; row?: Row }) & { server: Server } {
    try {
      const result = this.ctx.storage.transactionSync(change);
      return { ...result, server: this.server() };
    } catch (e) {
      if (e instanceof Error && e.message.includes("SQLITE_FULL")) return { error: "full", server: this.server() };
      throw e;
    }
  }

  /** メモの本文が `added` バイト増えると、上限を超えるか。databaseSize は、消して空いたところを数えない */
  private passesLimit(added: number): boolean {
    return this.sql.databaseSize + added > this.maxNotesTotal;
  }

  private imageBytes(): number {
    return this.meta<number>("image_bytes")!;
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
    this.sql.exec(
      "INSERT INTO meta (name, value) VALUES (?, ?) ON CONFLICT (name) DO UPDATE SET value = excluded.value",
      name,
      value,
    );
    return value;
  }
}
