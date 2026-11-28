import { hierarchy, treemap, treemapSquarify } from "d3-hierarchy";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ChildRow } from "../../lib/api";
import { formatBytes } from "../../lib/format";

/** 描く要素の上限。残りは「その他」にまとめる（PLAN.md「操作感と速度」） */
const MAX_TILES = 2000;

interface Tile {
  row: ChildRow | null;
  label: string;
  value: number;
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

/** 配置計算（純粋関数。テスト対象） */
export function layoutTiles(
  rows: ChildRow[],
  width: number,
  height: number,
  otherLabel: string,
): Tile[] {
  if (width <= 0 || height <= 0) return [];
  const sorted = rows.filter((r) => r.alloc > 0).sort((a, b) => b.alloc - a.alloc);
  const head = sorted.slice(0, MAX_TILES);
  const rest = sorted.slice(MAX_TILES).reduce((sum, r) => sum + r.alloc, 0);
  type Datum = { row: ChildRow | null; label: string; value: number; children?: Datum[] };
  const leaves: Datum[] = head.map((r) => ({ row: r, label: r.name, value: r.alloc }));
  if (rest > 0) leaves.push({ row: null, label: otherLabel, value: rest });
  if (leaves.length === 0) return [];
  const root = hierarchy<Datum>({ row: null, label: "", value: 0, children: leaves })
    .sum((d) => (d.children ? 0 : d.value))
    .sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
  const laid = treemap<Datum>().tile(treemapSquarify).size([width, height]).paddingInner(1)(root);
  return laid.leaves().map((n) => ({
    row: n.data.row,
    label: n.data.label,
    value: n.data.value,
    x0: n.x0,
    y0: n.y0,
    x1: n.x1,
    y1: n.y1,
  }));
}

export function Treemap({
  rows,
  selected,
  onSelect,
  onOpen,
}: {
  rows: ChildRow[];
  selected: number | null;
  onSelect: (row: ChildRow) => void;
  onOpen: (row: ChildRow) => void;
}) {
  const { t } = useTranslation();
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });

  useEffect(() => {
    const el = wrapRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(([entry]) => {
      if (entry) setSize({ w: entry.contentRect.width, h: entry.contentRect.height });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const tiles = useMemo(
    () => layoutTiles(rows, size.w, size.h, t("explore.other")),
    [rows, size, t],
  );

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(size.w * dpr);
    canvas.height = Math.round(size.h * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const css = getComputedStyle(canvas);
    const dirColor = css.getPropertyValue("--tile-dir").trim() || "#5b8bd6";
    const fileColor = css.getPropertyValue("--tile-file").trim() || "#9aa4b2";
    const textColor = css.getPropertyValue("--tile-text").trim() || "#fff";
    ctx.clearRect(0, 0, size.w, size.h);
    ctx.font = "12px 'Segoe UI', sans-serif";
    ctx.textBaseline = "top";
    // 色はリスクの意味だけに使うので、ここはフォルダ／ファイルの 2 階調だけ
    for (const tile of tiles) {
      const w = tile.x1 - tile.x0;
      const h = tile.y1 - tile.y0;
      ctx.fillStyle = tile.row?.isDir ? dirColor : fileColor;
      ctx.globalAlpha = tile.row && tile.row.id === selected ? 1 : 0.85;
      ctx.fillRect(tile.x0, tile.y0, w, h);
      ctx.globalAlpha = 1;
      if (tile.row && tile.row.id === selected) {
        ctx.strokeStyle = textColor;
        ctx.lineWidth = 2;
        ctx.strokeRect(tile.x0 + 1, tile.y0 + 1, w - 2, h - 2);
      }
      if (w > 60 && h > 20) {
        ctx.fillStyle = textColor;
        ctx.save();
        ctx.beginPath();
        ctx.rect(tile.x0, tile.y0, w, h);
        ctx.clip();
        ctx.fillText(tile.label, tile.x0 + 4, tile.y0 + 4);
        if (h > 36) ctx.fillText(formatBytes(tile.value), tile.x0 + 4, tile.y0 + 20);
        ctx.restore();
      }
    }
  }, [tiles, size, selected]);

  const hit = (e: React.MouseEvent) => {
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return null;
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    return tiles.find((tl) => x >= tl.x0 && x < tl.x1 && y >= tl.y0 && y < tl.y1) ?? null;
  };

  return (
    <div
      ref={wrapRef}
      className="relative min-h-[160px] flex-1 overflow-hidden rounded-lg border border-[var(--border)]"
      aria-label={t("explore.treemap")}
      role="img"
    >
      <canvas
        ref={canvasRef}
        className="absolute inset-0 h-full w-full"
        onClick={(e) => {
          const tile = hit(e);
          if (tile?.row) onSelect(tile.row);
        }}
        onDoubleClick={(e) => {
          const tile = hit(e);
          if (tile?.row) onOpen(tile.row);
        }}
      />
    </div>
  );
}
