import { describe, expect, it } from "vitest";
import { kindOf, normalizePath } from "../src/path";

describe("normalizePath", () => {
  it("NFC にそろえる", () => {
    expect(normalizePath("daily/か\u3099.md")).toBe("daily/が.md");
  });

  it("使えないパスは null", () => {
    for (const bad of ["", "/a.md", "a//b.md", "../a.md", "a/./b.md", ".git/a.md", "a/.b.md", "a\u0000.md", "a\\b.md"])
      expect(normalizePath(bad)).toBeNull();
  });
});

describe("kindOf", () => {
  it("拡張子でメモと画像を分ける（大文字でもよい）", () => {
    expect(kindOf("a.MD")).toBe("note");
    expect(["a.png", "a.JPG", "a.jpeg", "a.gif", "a.webp"].map(kindOf)).toEqual(Array(5).fill("image"));
    expect(kindOf("a.txt")).toBeNull();
    // オブジェクトが元から持つ名前は、拡張子ではない
    expect(kindOf("a.constructor")).toBeNull();
  });
});
