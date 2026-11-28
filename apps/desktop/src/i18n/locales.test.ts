import { describe, expect, it } from "vitest";
import en from "./locales/en.json";
import ja from "./locales/ja.json";

type Tree = { [k: string]: string | Tree };

function keys(t: Tree, prefix = ""): string[] {
  return Object.entries(t).flatMap(([k, v]) => (typeof v === "string" ? [`${prefix}${k}`] : keys(v, `${prefix}${k}.`)));
}

function placeholders(s: string): string[] {
  return [...s.matchAll(/\{\{(\w+)\}\}/g)].map((m) => m[1] ?? "").sort();
}

function get(t: Tree, path: string): string | undefined {
  let cur: string | Tree | undefined = t;
  for (const p of path.split(".")) cur = typeof cur === "object" ? cur[p] : undefined;
  return typeof cur === "string" ? cur : undefined;
}

describe("翻訳ファイル", () => {
  it("英語のキーはすべて日本語にもあり、埋め込み変数が一致する", () => {
    const jaKeys = new Set(keys(ja as Tree));
    for (const k of keys(en as Tree)) {
      expect(jaKeys.has(k), k).toBe(true);
      expect(placeholders(get(en as Tree, k) ?? ""), k).toEqual(placeholders(get(ja as Tree, k) ?? ""));
    }
  });

  it("日本語の文言に空のものが無い", () => {
    for (const k of keys(ja as Tree)) expect((get(ja as Tree, k) ?? "").trim().length, k).toBeGreaterThan(0);
  });
});
