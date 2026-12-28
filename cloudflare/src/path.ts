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

/** 画像の Content-Type。画像でないパスは null */
export function imageType(path: string): string | null {
  return IMAGE_TYPES.get(/\.([a-z]+)$/i.exec(path)?.[1].toLowerCase() ?? "") ?? null;
}

export function kindOf(path: string): Kind | null {
  if (/\.md$/i.test(path)) return "note";
  return imageType(path) ? "image" : null;
}
