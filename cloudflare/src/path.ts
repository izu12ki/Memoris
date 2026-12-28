export type Kind = "note" | "image";

/** NFC にそろえた相対パス。使えないパスは null */
export function normalizePath(raw: string): string | null {
  const path = raw.normalize("NFC");
  // 制御文字と \ はどこにも使えない
  if (/[\p{Cc}\\]/u.test(path)) return null;
  // 空の要素（絶対パスを含む）と、. で始まる要素（.. を含む）は使えない
  return path.split("/").every((part) => part !== "" && !part.startsWith(".")) ? path : null;
}

export function kindOf(path: string): Kind | null {
  if (/\.md$/i.test(path)) return "note";
  return /\.(png|jpe?g|gif|webp)$/i.test(path) ? "image" : null;
}
