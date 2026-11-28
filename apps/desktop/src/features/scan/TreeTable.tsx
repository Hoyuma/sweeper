import { useVirtualizer } from "@tanstack/react-virtual";
import { useRef } from "react";
import { useTranslation } from "react-i18next";
import type { ChildRow, SortKey } from "../../lib/api";
import { formatBytes, formatCount, formatDate, percent } from "../../lib/format";

const ROW_HEIGHT = 32;

export interface TreeTableProps {
  rows: ChildRow[];
  /** 割合の分母（表示中フォルダの割当サイズ） */
  parentAlloc: number;
  sort: SortKey;
  desc: boolean;
  selected: number | null;
  onSort: (key: SortKey) => void;
  onSelect: (row: ChildRow) => void;
  onOpen: (row: ChildRow) => void;
  onUp: () => void;
  onReveal: (row: ChildRow) => void;
  /** 片付けリストに追加（無ければボタンを出さない） */
  onAddToCart?: (row: ChildRow) => void;
  footer?: React.ReactNode;
}

const COLUMNS: { key: SortKey | "percent"; cls: string; align?: "right" }[] = [
  { key: "name", cls: "min-w-0 flex-1" },
  { key: "alloc", cls: "w-36", align: "right" },
  { key: "percent", cls: "w-32" },
  { key: "size", cls: "w-28", align: "right" },
  { key: "files", cls: "w-24", align: "right" },
  { key: "modified", cls: "w-28", align: "right" },
];

/** 仮想スクロールのツリー表。キーボード：↑↓ 移動、Enter 掘る、Backspace 戻る。 */
export function TreeTable(props: TreeTableProps) {
  const { t } = useTranslation();
  const { rows, selected } = props;
  const scrollRef = useRef<HTMLDivElement>(null);
  // TanStack Virtual は React Compiler の自動メモ化と相性が悪いので、このコンポーネントは対象外
  // eslint-disable-next-line react-hooks/incompatible-library
  const v = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
    // jsdom などレイアウトの無い環境でも描けるよう初期サイズを与える
    initialRect: { width: 900, height: 600 },
  });

  const selIndex = rows.findIndex((r) => r.id === selected);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const next = Math.max(
        0,
        Math.min(rows.length - 1, selIndex + (e.key === "ArrowDown" ? 1 : -1)),
      );
      const row = rows[next];
      if (row) {
        props.onSelect(row);
        v.scrollToIndex(next);
      }
    } else if (e.key === "Enter") {
      const row = rows[selIndex];
      if (row) props.onOpen(row);
    } else if (e.key === "Backspace") {
      e.preventDefault();
      props.onUp();
    }
  };

  return (
    <div
      className="flex min-h-0 flex-1 flex-col rounded-lg border border-[var(--border)] bg-[var(--surface)]"
      role="grid"
      aria-rowcount={rows.length}
      tabIndex={0}
      onKeyDown={onKeyDown}
      data-testid="tree-table"
    >
      <div role="row" className="flex border-b border-[var(--border)] px-3 py-2 text-xs font-semibold">
        {COLUMNS.map((c) => (
          <div
            key={c.key}
            role="columnheader"
            className={`${c.cls} px-1 ${c.align === "right" ? "text-right" : ""}`}
            aria-sort={
              c.key === props.sort ? (props.desc ? "descending" : "ascending") : undefined
            }
          >
            {c.key === "percent" ? (
              t("explore.col.percent")
            ) : (
              <button
                type="button"
                className="hover:underline"
                onClick={() => props.onSort(c.key as SortKey)}
              >
                {t(`explore.col.${c.key}`)}
                {c.key === props.sort && (props.desc ? " ▼" : " ▲")}
              </button>
            )}
          </div>
        ))}
      </div>
      <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto">
        {rows.length === 0 ? (
          <p className="p-4 text-sm text-[var(--muted)]">{t("explore.empty")}</p>
        ) : (
          <div style={{ height: v.getTotalSize(), position: "relative" }}>
            {v.getVirtualItems().map((item) => {
              const row = rows[item.index];
              if (!row) return null;
              const pct = percent(row.alloc, props.parentAlloc);
              const isSel = row.id === selected;
              return (
                <div
                  key={row.id}
                  role="row"
                  aria-selected={isSel}
                  data-testid="tree-row"
                  className={`group absolute left-0 flex w-full cursor-default items-center px-3 text-sm ${
                    isSel ? "bg-[var(--selected)]" : "hover:bg-[var(--hover)]"
                  }`}
                  style={{ height: ROW_HEIGHT, transform: `translateY(${item.start}px)` }}
                  onClick={() => props.onSelect(row)}
                  onDoubleClick={() => props.onOpen(row)}
                >
                  <div role="gridcell" className="flex min-w-0 flex-1 items-center gap-1.5 px-1">
                    <span aria-hidden="true">{row.isDir ? (row.link ? "↪" : "📁") : "📄"}</span>
                    <span className="truncate" title={row.name}>
                      {row.name}
                    </span>
                    <Badges row={row} />
                    <button
                      type="button"
                      className="ml-auto hidden shrink-0 rounded px-1 text-xs text-[var(--muted)] hover:underline group-hover:inline"
                      onClick={(e) => {
                        e.stopPropagation();
                        props.onReveal(row);
                      }}
                    >
                      {t("explore.openInExplorer")}
                    </button>
                    {props.onAddToCart && (
                      <button
                        type="button"
                        className="hidden shrink-0 rounded px-1 text-xs text-[var(--muted)] hover:underline group-hover:inline"
                        onClick={(e) => {
                          e.stopPropagation();
                          props.onAddToCart?.(row);
                        }}
                      >
                        {t("explore.addToCart")}
                      </button>
                    )}
                  </div>
                  <div role="gridcell" className="w-36 px-1 text-right tabular-nums">
                    {formatBytes(row.alloc)}
                  </div>
                  <div role="gridcell" className="flex w-32 items-center gap-1 px-1">
                    <div className="h-1.5 flex-1 overflow-hidden rounded bg-[var(--border)]">
                      <div className="h-full bg-[var(--accent)]" style={{ width: `${pct}%` }} />
                    </div>
                    <span className="w-10 text-right text-xs tabular-nums">{pct.toFixed(1)}%</span>
                  </div>
                  <div role="gridcell" className="w-28 px-1 text-right tabular-nums">
                    {formatBytes(row.size)}
                  </div>
                  <div role="gridcell" className="w-24 px-1 text-right tabular-nums">
                    {formatCount(row.files)}
                  </div>
                  <div role="gridcell" className="w-28 px-1 text-right tabular-nums">
                    {formatDate(row.modified)}
                  </div>
                </div>
              );
            })}
          </div>
        )}
        {props.footer}
      </div>
    </div>
  );
}

function Badges({ row }: { row: ChildRow }) {
  const { t } = useTranslation();
  const list = (["link", "placeholder", "unreadable", "hardlink", "skipped"] as const).filter(
    (k) => row[k],
  );
  return (
    <>
      {list.map((k) => (
        <span
          key={k}
          className="shrink-0 rounded border border-[var(--border)] px-1 text-[10px] text-[var(--muted)]"
        >
          {t(`explore.badge.${k}`)}
        </span>
      ))}
    </>
  );
}
