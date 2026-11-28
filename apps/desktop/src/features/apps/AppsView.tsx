import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { TFunction } from "i18next";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  type AppRow,
  type LeftoverRow,
  type UninstallEvent,
  type UninstallResult,
  detectLeftovers,
  exportAppList,
  listApps,
  measureApps,
  removeBrokenEntry,
  uninstallApps,
} from "../../lib/api";
import { formatBytes } from "../../lib/format";
import { cartKey, useCart } from "../../store/cart";
import { useScanStore } from "../../store/scan";

type SortKey = "name" | "size" | "lastUsed" | "installDate";

type Run =
  | { kind: "idle" }
  | { kind: "confirm"; apps: AppRow[] }
  | { kind: "running"; log: UninstallEvent[] }
  | { kind: "done"; log: UninstallEvent[]; leftovers: LeftoverRow[] };

/** アプリ：一覧（実測サイズ・最終使用日）、まとめてアンインストール、残骸、壊れた項目、リストの書き出し。 */
export function AppsView() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const apps = useQuery({ queryKey: ["apps"], queryFn: listApps, staleTime: 60_000 });
  const ids = useMemo(() => (apps.data ?? []).map((a) => a.id), [apps.data]);
  const sizes = useQuery({
    queryKey: ["appSizes", ids],
    queryFn: () => measureApps(ids),
    enabled: ids.length > 0,
    staleTime: Infinity,
  });
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("size");
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [run, setRun] = useState<Run>({ kind: "idle" });
  const [message, setMessage] = useState<string | null>(null);

  const sizeOf = (a: AppRow) => sizes.data?.[a.id] ?? a.estimatedSize ?? 0;
  const rows = useMemo(() => {
    const q = query.trim().toLowerCase();
    const list = (apps.data ?? []).filter(
      (a) => !q || a.name.toLowerCase().includes(q) || a.publisher.toLowerCase().includes(q),
    );
    const key = (a: AppRow): number | string =>
      sort === "name" ? a.name.toLowerCase() : sort === "size" ? -(sizes.data?.[a.id] ?? a.estimatedSize ?? 0) : sort === "lastUsed" ? (a.lastUsed ?? 0) : (a.installDate ?? "");
    return [...list].sort((x, y) => (key(x) < key(y) ? -1 : key(x) > key(y) ? 1 : 0));
  }, [apps.data, sizes.data, query, sort]);

  const broken = useMutation({
    mutationFn: removeBrokenEntry,
    onSuccess: (backup) => {
      setMessage(t("apps.brokenRemoved", { backup }));
      void qc.invalidateQueries({ queryKey: ["apps"] });
    },
    onError: (e) => setMessage(String(e)),
  });

  const start = (list: AppRow[]) => {
    const log: UninstallEvent[] = [];
    setRun({ kind: "running", log });
    void uninstallApps(
      list.map((a) => a.id),
      (e) => {
        log.push(e);
        if (e.kind === "done") {
          setRun({ kind: "done", log: [...log], leftovers: e.leftovers });
          setSelected(new Set());
          void qc.invalidateQueries({ queryKey: ["apps"] });
          void qc.invalidateQueries({ queryKey: ["operations"] });
        } else {
          setRun({ kind: "running", log: [...log] });
        }
      },
    ).catch((err: unknown) => {
      setMessage(String(err));
      setRun({ kind: "idle" });
    });
  };

  const findLeftovers = async () => {
    setRun({ kind: "running", log: [] });
    try {
      const l = await detectLeftovers();
      setRun({ kind: "done", log: [], leftovers: l });
    } catch (e) {
      setMessage(String(e));
      setRun({ kind: "idle" });
    }
  };

  if (apps.isPending) return <p className="text-[var(--muted)]">{t("common.loading")}</p>;
  if (apps.error) return <p role="alert">{t("error.generic", { message: String(apps.error) })}</p>;

  const chosen = (apps.data ?? []).filter((a) => selected.has(a.id));

  return (
    <div className="max-w-6xl space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <input
          type="search"
          className="input w-64"
          placeholder={t("apps.search")}
          aria-label={t("apps.search")}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <label className="flex items-center gap-1 text-sm">
          {t("apps.sort")}
          <select className="input" value={sort} onChange={(e) => setSort(e.target.value as SortKey)}>
            {(["size", "name", "lastUsed", "installDate"] as const).map((k) => (
              <option key={k} value={k}>
                {t(`apps.sortBy.${k}`)}
              </option>
            ))}
          </select>
        </label>
        <span className="ml-auto flex gap-2">
          <button type="button" className="btn" onClick={() => void findLeftovers()}>
            {t("apps.findLeftovers")}
          </button>
          <button
            type="button"
            className="btn"
            onClick={() =>
              void exportAppList("json")
                .then((p) => setMessage(t("apps.exported", { path: p })))
                .catch((e: unknown) => setMessage(String(e)))
            }
          >
            {t("apps.export")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={chosen.length === 0}
            onClick={() => setRun({ kind: "confirm", apps: chosen })}
          >
            {t("apps.uninstallSelected", { count: chosen.length })}
          </button>
        </span>
      </div>
      {message && (
        <p role="status" className="text-xs">
          {message}
        </p>
      )}

      {run.kind === "confirm" && (
        <ConfirmDialog apps={run.apps} onCancel={() => setRun({ kind: "idle" })} onOk={() => start(run.apps)} />
      )}
      {(run.kind === "running" || run.kind === "done") && (
        // 結果が出たら作り直して、初期選択（一致度「高」）を結果から決める
        <RunPanel key={run.kind} run={run} onClose={() => setRun({ kind: "idle" })} />
      )}

      <table className="w-full text-sm" data-testid="apps-table">
        <thead>
          <tr className="text-left text-xs text-[var(--muted)]">
            <th className="w-8" />
            <th>{t("apps.col.name")}</th>
            <th>{t("apps.col.kind")}</th>
            <th className="text-right">{t("apps.col.size")}</th>
            <th className="text-right">{t("apps.col.installed")}</th>
            <th className="text-right">{t("apps.col.lastUsed")}</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {rows.map((a) => (
            <tr key={a.id} className="border-t border-[var(--border)]" data-testid="app-row">
              <td>
                <input
                  type="checkbox"
                  aria-label={t("apps.select", { name: a.name })}
                  disabled={a.noRemove || a.broken}
                  checked={selected.has(a.id)}
                  onChange={() => {
                    const next = new Set(selected);
                    if (next.has(a.id)) next.delete(a.id);
                    else next.add(a.id);
                    setSelected(next);
                  }}
                />
              </td>
              <td className="py-1">
                <div className="font-medium">{a.name}</div>
                <div className="text-xs text-[var(--muted)]">
                  {a.publisher} {a.version}
                </div>
              </td>
              <td className="text-xs">
                {t(`apps.kind.${a.kind}`)}
                {!a.silent && <span className="ml-1 text-[var(--muted)]">（{t("apps.interactive")}）</span>}
              </td>
              <td className="text-right tabular-nums">{sizeOf(a) > 0 ? formatBytes(sizeOf(a)) : "—"}</td>
              <td className="text-right tabular-nums text-xs">{formatInstallDate(a.installDate)}</td>
              <td className="text-right tabular-nums text-xs">
                {a.lastUsed ? new Date(a.lastUsed).toLocaleDateString("ja-JP") : "—"}
              </td>
              <td className="text-right">
                {a.broken && (
                  <button
                    type="button"
                    className="btn text-xs"
                    disabled={broken.isPending}
                    onClick={() => {
                      if (window.confirm(t("apps.brokenConfirm", { name: a.name }))) broken.mutate(a.id);
                    }}
                  >
                    {t("apps.removeBroken")}
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function formatInstallDate(d: string | null): string {
  return d ? `${d.slice(0, 4)}/${d.slice(4, 6)}/${d.slice(6, 8)}` : "—";
}

function ConfirmDialog({ apps, onOk, onCancel }: { apps: AppRow[]; onOk: () => void; onCancel: () => void }) {
  const { t } = useTranslation();
  const interactive = apps.filter((a) => !a.silent);
  return (
    <div role="dialog" aria-modal="true" aria-labelledby="uninstall-title" className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4">
      <h3 id="uninstall-title" className="font-semibold">
        {t("apps.confirmTitle", { count: apps.length })}
      </h3>
      <ul className="my-2 list-disc pl-6 text-sm">
        {apps.map((a) => (
          <li key={a.id}>{a.name}</li>
        ))}
      </ul>
      <p className="text-xs text-[var(--muted)]">{t("apps.confirmNote")}</p>
      {interactive.length > 0 && (
        <p className="text-xs">{t("apps.interactiveNote", { names: interactive.map((a) => a.name).join("、") })}</p>
      )}
      <div className="mt-3 flex gap-2">
        <button type="button" className="btn" onClick={onCancel}>
          {t("cleanup.back")}
        </button>
        <button type="button" className="btn btn-primary" onClick={onOk}>
          {t("apps.confirmOk")}
        </button>
      </div>
    </div>
  );
}

function RunPanel({
  run,
  onClose,
}: {
  run: Extract<Run, { kind: "running" } | { kind: "done" }>;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const add = useCart((s) => s.add);
  const setView = useScanStore((s) => s.setView);
  const leftovers = run.kind === "done" ? run.leftovers : [];
  const [picked, setPicked] = useState<Set<string>>(
    () => new Set(leftovers.filter((l) => l.confidence === "high" && !l.denied).map((l) => l.path)),
  );
  return (
    <section className="space-y-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4" data-testid="uninstall-run">
      <ul className="space-y-0.5 text-sm">
        {run.log.map((e, i) => (
          <li key={i}>{describe(e, t)}</li>
        ))}
      </ul>
      {run.kind === "running" && <p aria-live="polite">{t("apps.running")}</p>}
      {run.kind === "done" && (
        <>
          <h4 className="text-sm font-semibold">{t("apps.leftovers", { count: leftovers.length })}</h4>
          <ul className="space-y-1 text-xs" data-testid="leftovers">
            {leftovers.map((l) => (
              <li key={l.path} className="flex items-center gap-2">
                <input
                  type="checkbox"
                  aria-label={l.path}
                  disabled={Boolean(l.denied)}
                  checked={picked.has(l.path)}
                  onChange={() => {
                    const next = new Set(picked);
                    if (next.has(l.path)) next.delete(l.path);
                    else next.add(l.path);
                    setPicked(next);
                  }}
                />
                <span className="w-12">{t(`apps.confidence.${l.confidence}`)}</span>
                <span className="min-w-0 flex-1 truncate font-mono" title={l.path}>
                  {l.path}
                </span>
                <span className="text-[var(--muted)]">{l.denied ? `🔒 ${l.denied}` : l.reason}</span>
                <span className="w-20 text-right tabular-nums">{formatBytes(l.alloc)}</span>
              </li>
            ))}
          </ul>
          <div className="flex gap-2">
            <button type="button" className="btn" onClick={onClose}>
              {t("apps.close")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={picked.size === 0}
              onClick={() => {
                add(
                  leftovers
                    .filter((l) => picked.has(l.path))
                    .map((l) => {
                      const entry = { kind: "leftover" as const, path: l.path };
                      return { key: cartKey(entry), entry, label: t("apps.leftoverLabel", { app: l.app ?? "—" }), path: l.path, alloc: l.alloc };
                    }),
                );
                setView("cleanup");
              }}
            >
              {t("apps.addLeftovers")}
            </button>
          </div>
        </>
      )}
    </section>
  );
}

function describe(e: UninstallEvent, t: TFunction): string {
  switch (e.kind) {
    case "restorePoint":
      return e.result.kind === "created" ? `✓ ${t("apps.point.created")}` : `⚠ ${t(`apps.point.${e.result.kind}`)}`;
    case "started":
      return `… ${e.name}`;
    case "finished":
      return resultText(e.result, t);
    case "done":
      return "";
  }
}

function resultText(r: UninstallResult, t: TFunction): string {
  if (r.kind === "failed") return `✗ ${t("apps.result.failed", { code: r.code })}`;
  if (r.kind === "couldNotStart") return `✗ ${r.message}`;
  const ok = r.kind === "success" || r.kind === "rebootRequired" || r.kind === "alreadyRemoved";
  return `${ok ? "✓" : "–"} ${t(`apps.result.${r.kind}`)}`;
}
