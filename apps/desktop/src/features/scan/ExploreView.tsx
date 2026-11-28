import { keepPreviousData, useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  type ChildRow,
  type SortKey,
  extensionSummary,
  getNode,
  listChildren,
  openInExplorer,
  searchNodes,
} from "../../lib/api";
import { formatBytes, formatCount } from "../../lib/format";
import { cartKey, useCart } from "../../store/cart";
import { useScanStore } from "../../store/scan";
import { TreeTable } from "./TreeTable";
import { Treemap } from "./Treemap";

const PAGE = 1000;

export function ExploreView() {
  const { t } = useTranslation();
  const root = useScanStore((s) => s.activeRoot);
  const scan = useScanStore((s) => (root ? s.scans[root] : undefined));
  const nodeId = useScanStore((s) => s.nodeId);
  const goTo = useScanStore((s) => s.goTo);
  const generation = useScanStore((s) => s.generation);
  const [sort, setSort] = useState<SortKey>("alloc");
  const [desc, setDesc] = useState(true);
  const [selected, setSelected] = useState<number | null>(null);
  const [query, setQuery] = useState("");

  const scanId = scan?.scanId ?? -1;
  const ready = scanId >= 0;
  // スキャン中は 1 秒ごとに取り直す（スキャン済みの部分から掘れる）
  const refetchInterval = scan?.running ? 1000 : false;

  const node = useQuery({
    queryKey: ["node", scanId, nodeId, generation],
    queryFn: () => getNode(scanId, nodeId),
    enabled: ready,
    refetchInterval,
    placeholderData: keepPreviousData,
  });
  // 「さらに表示」は次のオフセットのページを足していく（1 ページの上限は Rust 側で 5000）
  const children = useInfiniteQuery({
    queryKey: ["children", scanId, nodeId, sort, desc, generation],
    queryFn: ({ pageParam }) =>
      listChildren({ scanId, nodeId, sort, desc, offset: pageParam, limit: PAGE }),
    initialPageParam: 0,
    getNextPageParam: (last) =>
      last.offset + last.items.length < last.total ? last.offset + last.items.length : undefined,
    enabled: ready && !query,
    refetchInterval,
    placeholderData: keepPreviousData,
  });
  const search = useQuery({
    queryKey: ["search", scanId, nodeId, query, generation],
    queryFn: () => searchNodes(scanId, nodeId, query, 500),
    enabled: ready && query.trim().length > 0,
  });
  const exts = useQuery({
    queryKey: ["ext", scanId, nodeId, generation],
    queryFn: () => extensionSummary(scanId, nodeId, 12),
    enabled: ready && !scan?.running,
  });

  if (!root || !scan || !ready) {
    return <p className="text-[var(--muted)]">{t("explore.pickDrive")}</p>;
  }

  const navigate = (id: number) => {
    goTo(id);
    setSelected(null);
    setQuery("");
  };
  const open = (row: ChildRow) => {
    if (row.isDir && !row.link) navigate(row.id);
  };
  const crumbs = node.data?.breadcrumbs ?? [];
  const up = () => {
    const parent = crumbs[crumbs.length - 2];
    if (parent) navigate(parent.id);
  };
  const onSort = (key: SortKey) => {
    if (key === sort) setDesc(!desc);
    else {
      setSort(key);
      setDesc(key !== "name");
    }
  };
  const reveal = (row: ChildRow) => void openInExplorer(scanId, row.id);
  // 手で選んだものは必ず隔離（元に戻せる）。最終判断は計画作成時に Rust 側のガードが行う
  const addToCart = (row: ChildRow) => {
    const entry = { kind: "manual" as const, scanId, nodeId: row.id };
    useCart.getState().add([
      { key: cartKey(entry), entry, label: t("explore.manual"), path: row.name, alloc: row.alloc },
    ]);
  };

  const searching = query.trim().length > 0;
  const childRows = children.data?.pages.flatMap((p) => p.items) ?? [];
  const childTotal = children.data?.pages[0]?.total ?? 0;
  const rows = searching ? (search.data?.items ?? []) : childRows;
  const total = searching ? (search.data?.total ?? 0) : childTotal;
  const parentAlloc = node.data?.row.alloc ?? 0;

  return (
    <div className="flex h-full min-h-0 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className="btn" onClick={up} disabled={crumbs.length < 2}>
          ↑ {t("explore.up")}
        </button>
        <nav aria-label="breadcrumb" className="flex min-w-0 flex-1 flex-wrap items-center gap-1 text-sm">
          {crumbs.map((c, i) => (
            <span key={c.id} className="flex items-center gap-1">
              {i > 0 && <span className="text-[var(--muted)]">›</span>}
              <button
                type="button"
                className="max-w-48 truncate hover:underline"
                aria-current={i === crumbs.length - 1 ? "page" : undefined}
                onClick={() => navigate(c.id)}
              >
                {c.name}
              </button>
            </span>
          ))}
          {node.data && (
            <span className="ml-2 text-xs text-[var(--muted)]">
              {formatBytes(node.data.row.alloc)} · {formatCount(node.data.row.files)}
            </span>
          )}
        </nav>
        <input
          type="search"
          className="input w-56"
          placeholder={t("explore.search")}
          aria-label={t("explore.search")}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </div>
      {searching && (
        <p className="text-xs text-[var(--muted)]">
          {t("explore.searchResults", { count: total })}
        </p>
      )}
      <div className="flex min-h-0 flex-1 flex-col gap-3 xl:flex-row">
        <TreeTable
          rows={rows}
          parentAlloc={parentAlloc}
          sort={sort}
          desc={desc}
          selected={selected}
          onSort={onSort}
          onSelect={(r) => setSelected(r.id)}
          onOpen={open}
          onUp={up}
          onReveal={reveal}
          onAddToCart={addToCart}
          footer={
            !searching && total > rows.length ? (
              <button
                type="button"
                className="btn m-2"
                disabled={children.isFetchingNextPage}
                onClick={() => void children.fetchNextPage()}
              >
                {t("explore.more", { count: total - rows.length })}
              </button>
            ) : null
          }
        />
        <div className="flex min-h-[200px] flex-col gap-3 xl:w-[40%]">
          <Treemap
            rows={searching ? [] : rows}
            selected={selected}
            onSelect={(r) => setSelected(r.id)}
            onOpen={open}
          />
          {exts.data && exts.data.length > 0 && (
            <section className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-3">
              <h3 className="mb-1 text-xs font-semibold">{t("explore.extensions")}</h3>
              <ul className="grid grid-cols-[1fr_auto_auto] gap-x-3 text-xs">
                {exts.data.map((e) => (
                  <li key={e.ext} className="contents">
                    <span className="truncate">{e.ext ? `.${e.ext}` : t("explore.noExt")}</span>
                    <span className="text-right tabular-nums text-[var(--muted)]">
                      {formatCount(e.files)}
                    </span>
                    <span className="text-right tabular-nums">{formatBytes(e.alloc)}</span>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
