import { describe, expect, it } from "vitest";
import type { ChildRow } from "../../lib/api";
import { layoutTiles } from "./Treemap";

const row = (id: number, alloc: number): ChildRow => ({
  id,
  name: `n${id}`,
  isDir: id % 2 === 0,
  size: alloc,
  alloc,
  cloud: 0,
  files: 1,
  dirs: 0,
  modified: null,
  link: false,
  placeholder: false,
  unreadable: false,
  hardlink: false,
  skipped: false,
});

describe("layoutTiles", () => {
  it("面積はサイズに比例し、領域内に収まる", () => {
    const tiles = layoutTiles([row(1, 300), row(2, 100), row(3, 0)], 400, 100, "その他");
    expect(tiles).toHaveLength(2); // 0 バイトは描かない
    const area = (t: (typeof tiles)[number]) => (t.x1 - t.x0) * (t.y1 - t.y0);
    const [big, small] = tiles;
    if (!big || !small) throw new Error("タイルが 2 つある");
    expect(area(big) / area(small)).toBeGreaterThan(2);
    for (const t of tiles) {
      expect(t.x0).toBeGreaterThanOrEqual(0);
      expect(t.x1).toBeLessThanOrEqual(400);
      expect(t.y1).toBeLessThanOrEqual(100);
    }
  });

  it("上限を超えた分は「その他」にまとめる", () => {
    const rows = Array.from({ length: 2100 }, (_, i) => row(i + 1, 1000 - (i % 10)));
    const tiles = layoutTiles(rows, 1000, 1000, "その他");
    expect(tiles).toHaveLength(2001);
    expect(tiles.some((t) => t.row === null && t.label === "その他")).toBe(true);
  });

  it("サイズ 0 の領域では描かない", () => {
    expect(layoutTiles([row(1, 10)], 0, 100, "x")).toEqual([]);
  });
});
