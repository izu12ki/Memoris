/**
 * 置き場所。`note` は Durable Object、`image` は R2。値は変えないが、`image` には画像でないファイルも入る。
 * サーバーは、名前の形、大きさ、合計だけを決める。どのファイルを同期するかは、アプリが決める。
 */
export type Kind = "note" | "image";

/** NFC にそろえた相対パス。使えないパスは null */
export function normalizePath(raw: string): string | null {
  const path = raw.normalize("NFC");
  // 制御文字と \ はどこにも使えない
  if (/[\p{Cc}\\]/u.test(path)) return null;
  // 空の要素（絶対パスを含む）と、. で始まる要素（.. を含む）は使えない
  return path.split("/").every((part) => part !== "" && !part.startsWith(".")) ? path : null;
}

const IMAGE_TYPES = new Map([
  ["png", "image/png"],
  ["jpg", "image/jpeg"],
  ["jpeg", "image/jpeg"],
  ["gif", "image/gif"],
  ["webp", "image/webp"],
]);

export function contentType(path: string): string {
  if (kindOf(path) === "note") return "text/markdown; charset=utf-8";
  return IMAGE_TYPES.get(/\.([a-z]+)$/i.exec(path)?.[1].toLowerCase() ?? "") ?? "application/octet-stream";
}

/** 拡張子だけで決める。用意した Worker は新しくならないので、知らない拡張子も断らない */
export function kindOf(path: string): Kind {
  return /\.md$/i.test(path) ? "note" : "image";
}
