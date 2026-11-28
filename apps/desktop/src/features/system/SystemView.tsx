import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  type ActionResult,
  type HibernateState,
  type SystemAction,
  analyzeSystem,
  runSystemAction,
  systemStatus,
} from "../../lib/api";
import { formatBytes } from "../../lib/format";
import { RiskBadge } from "../categories/RiskBadge";
import { useDetection } from "../categories/useDetection";

/** システム：公式手段での整理、巨大システムファイル、復元ポイント、仮想ディスク。すべて「システム」リスク。 */
export function SystemView() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const status = useQuery({ queryKey: ["systemStatus"], queryFn: systemStatus });
  const analysis = useQuery({ queryKey: ["systemAnalysis"], queryFn: analyzeSystem, enabled: false });
  const detection = useDetection();
  const [result, setResult] = useState<ActionResult | string | null>(null);
  const [handlers, setHandlers] = useState<Set<string>>(new Set());
  const run = useMutation({
    mutationFn: runSystemAction,
    onSuccess: (r) => {
      setResult(r);
      for (const k of ["systemStatus", "systemAnalysis", "detection", "operations"]) {
        void qc.invalidateQueries({ queryKey: [k] });
      }
    },
    onError: (e) => setResult(String(e)),
  });

  const confirmRun = (action: SystemAction, warning: string) => {
    if (window.confirm(`${warning}\n\n${t("system.confirmTail")}`)) run.mutate(action);
  };

  if (status.isPending) return <p className="text-[var(--muted)]">{t("common.loading")}</p>;
  if (status.error || !status.data) return <p role="alert">{t("error.generic", { message: String(status.error) })}</p>;
  const s = status.data;
  const disabled = !s.systemOpsAllowed || run.isPending;

  // カテゴリ検出のうち、公式手段で消すもの
  const handlerItems = (detection.data?.rules ?? [])
    .filter((r) => r.method === "handler" && r.handler && r.handler !== "recycle-bin" && r.handler !== "dism-component-cleanup")
    .filter((r) => s.handlers.some((h) => h.toLowerCase() === r.handler?.toLowerCase()))
    .map((r) => ({
      rule: r,
      bytes: (detection.data?.items ?? []).filter((i) => i.ruleId === r.id).reduce((a, i) => a + i.alloc, 0),
    }))
    .filter((x) => x.bytes > 0);
  const recycle = (detection.data?.items ?? []).find((i) => i.ruleId === "recycle.bin");

  return (
    <div className="max-w-5xl space-y-6">
      {!s.elevated && <p role="alert" className="rounded border border-[var(--border)] p-3 text-sm">{t("system.needAdmin")}</p>}
      {s.elevated && s.managed && !s.systemOpsAllowed && (
        <p role="alert" className="rounded border border-[var(--border)] p-3 text-sm">{t("system.managed")}</p>
      )}
      <p className="text-xs text-[var(--muted)]">{t("system.intro")}</p>
      {result && (
        <p role="status" className="rounded border border-[var(--border)] p-2 text-sm" data-testid="system-result">
          {typeof result === "string"
            ? `✗ ${result}`
            : `${result.success ? "✓" : "✗"} ${result.message}${result.restorePoint?.kind === "protectionOff" ? `（${t("apps.point.protectionOff")}）` : ""}${result.undoEntry ? ` — ${t("system.undoHint")}` : ""}`}
        </p>
      )}

      <Section title={t("system.cleanup")}>
        <ul className="space-y-1 text-sm">
          {handlerItems.map(({ rule, bytes }) => (
            <li key={rule.id} className="flex items-center gap-2">
              <input
                type="checkbox"
                aria-label={rule.name}
                checked={handlers.has(rule.handler ?? "")}
                onChange={() => {
                  const n = new Set(handlers);
                  const h = rule.handler ?? "";
                  if (n.has(h)) n.delete(h);
                  else n.add(h);
                  setHandlers(n);
                }}
              />
              <span className="flex-1">{rule.name}</span>
              <span className="tabular-nums">{formatBytes(bytes)}</span>
            </li>
          ))}
        </ul>
        <button
          type="button"
          className="btn"
          disabled={disabled || handlers.size === 0}
          onClick={() => confirmRun({ kind: "cleanupHandlers", names: [...handlers] }, t("system.cleanupWarn"))}
        >
          {t("system.runCleanup")}
        </button>
        {recycle && (
          <div className="flex items-center gap-2 text-sm">
            <span className="flex-1">{t("category.recycle-bin")}：{formatBytes(recycle.alloc)}</span>
            <button
              type="button"
              className="btn"
              disabled={disabled}
              onClick={() => confirmRun({ kind: "emptyRecycleBin" }, t("system.recycleWarn"))}
            >
              {t("system.emptyRecycle")}
            </button>
          </div>
        )}
      </Section>

      <Section title={t("system.componentStore")}>
        <button type="button" className="btn" disabled={!s.elevated || analysis.isFetching} onClick={() => void analysis.refetch()}>
          {analysis.isFetching ? t("system.analyzing") : t("system.analyze")}
        </button>
        {analysis.data?.componentStore && (
          <p className="text-sm">
            {t("system.storeInfo", {
              actual: formatBytes(analysis.data.componentStore.actualSize ?? 0),
              explorer: formatBytes(analysis.data.componentStore.explorerSize ?? 0),
              packages: analysis.data.componentStore.reclaimablePackages ?? 0,
            })}
          </p>
        )}
        <button type="button" className="btn" disabled={disabled} onClick={() => confirmRun({ kind: "componentCleanup" }, t("system.componentWarn"))}>
          {t("system.componentCleanup")}
        </button>
      </Section>

      <Section title={t("system.hibernate")}>
        <p className="text-sm">
          {t("system.hibernateNow", { state: t(`system.hib.${s.hibernate}`), size: s.hiberfilBytes != null ? formatBytes(s.hiberfilBytes) : "—" })}
        </p>
        <div className="flex gap-2">
          {(["reduced", "off", "full"] as HibernateState[])
            .filter((h) => h !== s.hibernate)
            .map((h) => (
              <button
                key={h}
                type="button"
                className="btn"
                disabled={disabled}
                onClick={() => confirmRun({ kind: "setHibernate", state: h }, t(`system.hibWarn.${h}`))}
              >
                {t(`system.hibSet.${h}`)}
              </button>
            ))}
        </div>
      </Section>

      <Section title={t("system.pagefile")}>
        <p className="text-sm">{t("system.pagefileInfo", { size: s.pagefileBytes != null ? formatBytes(s.pagefileBytes) : "—" })}</p>
      </Section>

      <Section title={t("system.shadows")}>
        <p className="text-sm">{t("system.shadowCount", { count: s.shadowCopies.length })}</p>
        <button
          type="button"
          className="btn"
          disabled={disabled || s.shadowCopies.length < 2}
          onClick={() => confirmRun({ kind: "deleteOldShadows" }, t("system.shadowWarn"))}
        >
          {t("system.deleteOldShadows")}
        </button>
      </Section>

      <Section title={t("system.reserved")}>
        <p className="text-sm">
          {analysis.data?.enabled == null ? t("system.reservedUnknown") : t(analysis.data.enabled ? "system.reservedOn" : "system.reservedOff")}
        </p>
        {analysis.data?.enabled != null && (
          <button
            type="button"
            className="btn"
            disabled={disabled}
            onClick={() =>
              confirmRun(
                { kind: "setReservedStorage", enabled: !analysis.data?.enabled },
                t(analysis.data?.enabled ? "system.reservedWarnOff" : "system.reservedWarnOn"),
              )
            }
          >
            {t(analysis.data.enabled ? "system.reservedDisable" : "system.reservedEnable")}
          </button>
        )}
      </Section>

      <Section title={t("system.searchIndex")}>
        <p className="text-sm">{t("system.searchIndexInfo", { size: s.searchIndexBytes != null ? formatBytes(s.searchIndexBytes) : "—" })}</p>
      </Section>

      <Section title={t("system.vhd")}>
        {s.virtualDisks.length === 0 ? (
          <p className="text-sm text-[var(--muted)]">{t("system.noVhd")}</p>
        ) : (
          <ul className="space-y-1 text-sm" data-testid="vhd-list">
            {s.virtualDisks.map((d) => (
              <li key={d.path} className="flex items-center gap-2">
                <span className="w-32">{d.owner}</span>
                <span className="min-w-0 flex-1 truncate font-mono text-xs" title={d.path}>
                  {d.path}
                </span>
                <span className="tabular-nums">{formatBytes(d.size)}</span>
                <button
                  type="button"
                  className="btn"
                  disabled={disabled}
                  onClick={() => confirmRun({ kind: "compactVhd", path: d.path }, t("system.vhdWarn"))}
                >
                  {t("system.compact")}
                </button>
              </li>
            ))}
          </ul>
        )}
      </Section>
    </div>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="space-y-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4">
      <h3 className="flex items-center gap-2 font-semibold">
        {title} <RiskBadge risk="system" />
      </h3>
      {children}
    </section>
  );
}
