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
  it(".md だけをメモにし、ほかはどれも R2 に置く（大文字でもよい）", () => {
    expect(["a.md", "daily/a.MD"].map(kindOf)).toEqual(["note", "note"]);
    const others = ["a.png", "a.JPG", "a.svg", "a.heic", "a.pdf", "a.txt", "a.md.zip", "README", "md", "a.md/b", "a."];
    expect(others.map(kindOf)).toEqual(others.map(() => "image"));
  });
});
