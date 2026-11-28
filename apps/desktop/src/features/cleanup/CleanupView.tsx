import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  type ItemProgress,
  type Outcome,
  type PlanView,
  type RunSummary,
  buildPlan,
  cancelCleanup,
  executePlan,
} from "../../lib/api";
import { formatBytes, formatCount } from "../../lib/format";
import { useCart } from "../../store/cart";

type Phase =
  | { kind: "list" }
  | { kind: "planning" }
  | { kind: "review"; plan: PlanView }
  | { kind: "running"; plan: PlanView; done: ItemProgress[] }
  | { kind: "finished"; plan: PlanView; done: ItemProgress[]; summary: RunSummary }
  | { kind: "error"; message: string };

/** 片付けリスト：確認（実行計画）→ 実行 → 結果。 */
export function CleanupView() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const cartMap = useCart((s) => s.items);
  const items = Object.values(cartMap);
  const remove = useCart((s) => s.remove);
  const clear = useCart((s) => s.clear);
  const [phase, setPhase] = useState<Phase>({ kind: "list" });
  const total = items.reduce((s, i) => s + i.alloc, 0);

  const plan = async () => {
    setPhase({ kind: "planning" });
    try {
      const p = await buildPlan(items.map((i) => i.entry));
      setPhase({ kind: "review", plan: p });
    } catch (e) {
      setPhase({ kind: "error", message: String(e) });
    }
  };

  const run = async (p: PlanView) => {
    const done: ItemProgress[] = [];
    setPhase({ kind: "running", plan: p, done: [] });
    try {
      await executePlan(p.id, (e) => {
        if (e.kind === "item") {
          done.push(e);
          setPhase({ kind: "running", plan: p, done: [...done] });
        } else if (e.kind === "finished") {
          setPhase({ kind: "finished", plan: p, done: [...done], summary: e.summary });
          clear();
          // 数字を更新する（再スキャンはしない。インデックスは Rust 側で更新済み）
          for (const k of ["detection", "children", "node", "ext", "quarantine", "operations"]) {
            void qc.invalidateQueries({ queryKey: [k] });
          }
        } else {
          setPhase({ kind: "error", message: e.message });
        }
      });
    } catch (e) {
      setPhase({ kind: "error", message: String(e) });
    }
  };

  if (phase.kind === "error") {
    return (
      <div className="space-y-3">
        <p role="alert">{t("error.generic", { message: phase.message })}</p>
        <button type="button" className="btn" onClick={() => setPhase({ kind: "list" })}>
          {t("cleanup.back")}
        </button>
      </div>
    );
  }

  if (phase.kind === "review") {
    const p = phase.plan;
    return (
      <div className="max-w-4xl space-y-4" data-testid="plan-review">
        <h3 className="font-semibold">{t("cleanup.reviewTitle")}</h3>
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 text-sm">
          <dt>{t("cleanup.deleteNow")}</dt>
          <dd className="tabular-nums">{formatBytes(p.deleteBytes)}</dd>
          <dt>{t("cleanup.quarantine")}</dt>
          <dd className="tabular-nums">{formatBytes(p.quarantineBytes)}</dd>
          <dt>{t("cleanup.count")}</dt>
          <dd className="tabular-nums">{formatCount(p.items.length)}</dd>
        </dl>
        {p.runningApps.length > 0 && (
          <p role="alert" className="rounded border border-[var(--color-risk-review)] p-2 text-sm">
            ⚠ {t("cleanup.closeApps", { apps: p.runningApps.join("、") })}
          </p>
        )}
        <ul className="space-y-1 text-xs">
          {p.items.map((i) => (
            <li key={i.path} className="flex gap-2">
              <span className="w-20 shrink-0">{t(`cleanup.action.${i.action}`)}</span>
              <span className="min-w-0 flex-1 truncate font-mono">{i.path}</span>
              <span className="w-20 text-right tabular-nums">{formatBytes(i.alloc)}</span>
            </li>
          ))}
        </ul>
        {p.rejected.length > 0 && (
          <section>
            <h4 className="text-sm font-semibold">{t("cleanup.rejected")}</h4>
            <ul className="space-y-1 text-xs" data-testid="plan-rejected">
              {p.rejected.map((r) => (
                <li key={r.path} className="flex gap-2">
                  <span aria-hidden="true">🔒</span>
                  <span className="min-w-0 flex-1 truncate font-mono">{r.path}</span>
                  <span>{r.reason}</span>
                </li>
              ))}
            </ul>
          </section>
        )}
        <p className="text-xs text-[var(--muted)]">{t("cleanup.revalidateNote")}</p>
        <div className="flex gap-2">
          <button type="button" className="btn" onClick={() => setPhase({ kind: "list" })}>
            {t("cleanup.back")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={p.items.length === 0}
            onClick={() => void run(p)}
          >
            {t("cleanup.execute")}
          </button>
        </div>
      </div>
    );
  }

  if (phase.kind === "running" || phase.kind === "finished") {
    const { plan: p, done } = phase;
    return (
      <div className="max-w-4xl space-y-4">
        {phase.kind === "running" ? (
          <div className="flex items-center gap-3">
            <p aria-live="polite">
              {t("cleanup.running", { done: done.length, total: p.items.length })}
            </p>
            <button type="button" className="btn" onClick={() => void cancelCleanup()}>
              {t("drive.cancel")}
            </button>
          </div>
        ) : (
          <Summary summary={phase.summary} />
        )}
        <ul className="space-y-1 text-xs" data-testid="run-results">
          {done.map((d) => (
            <li key={d.index} className="flex gap-2">
              <OutcomeBadge outcome={d.outcome} />
              <span className="min-w-0 flex-1 truncate font-mono">{d.path}</span>
            </li>
          ))}
        </ul>
        {phase.kind === "finished" && (
          <button type="button" className="btn" onClick={() => setPhase({ kind: "list" })}>
            {t("cleanup.back")}
          </button>
        )}
      </div>
    );
  }

  return (
    <div className="max-w-4xl space-y-4">
      {items.length === 0 ? (
        <p className="text-[var(--muted)]">{t("cleanup.empty")}</p>
      ) : (
        <>
          <p className="text-sm">
            {t("cleanup.summary", { count: items.length, bytes: formatBytes(total) })}
          </p>
          <ul className="space-y-1 text-sm" data-testid="cart">
            {items.map((i) => (
              <li key={i.key} className="flex items-center gap-2">
                <span className="w-48 shrink-0 truncate">{i.label}</span>
                <span className="min-w-0 flex-1 truncate font-mono text-xs">{i.path}</span>
                <span className="w-20 text-right tabular-nums">{formatBytes(i.alloc)}</span>
                <button type="button" className="btn" onClick={() => remove(i.key)}>
                  {t("settings.remove")}
                </button>
              </li>
            ))}
          </ul>
          <div className="flex gap-2">
            <button type="button" className="btn" onClick={clear}>
              {t("cleanup.clear")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={phase.kind === "planning"}
              onClick={() => void plan()}
            >
              {t("cleanup.review")}
            </button>
          </div>
        </>
      )}
    </div>
  );
}

function Summary({ summary: s }: { summary: RunSummary }) {
  const { t } = useTranslation();
  return (
    <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4" data-testid="run-summary">
      <p className="font-semibold">{t("cleanup.finished")}</p>
      <p className="text-sm">
        {t("cleanup.freed", { bytes: formatBytes(s.freed) })}
        {s.quarantined > 0 && ` · ${t("cleanup.quarantinedBytes", { bytes: formatBytes(s.quarantinedBytes) })}`}
      </p>
      <p className="text-xs text-[var(--muted)]">
        {t("cleanup.counts", {
          done: s.done + s.quarantined + s.scheduled,
          skipped: s.skipped,
          failed: s.failed,
        })}
      </p>
    </div>
  );
}

function OutcomeBadge({ outcome: o }: { outcome: Outcome }) {
  const { t } = useTranslation();
  const text =
    o.kind === "done"
      ? `✓ ${t("cleanup.outcome.done", { bytes: formatBytes(o.freed) })}${
          o.report.skipped > 0 ? t("cleanup.outcome.partial", { count: o.report.skipped }) : ""
        }`
      : o.kind === "quarantined"
        ? `📦 ${t("cleanup.outcome.quarantined")}`
        : o.kind === "scheduled"
          ? `⏲ ${t("cleanup.outcome.scheduled")}`
          : o.kind === "skipped"
            ? `– ${t(`cleanup.skip.${o.reason.type}`)}${o.reason.type === "appRunning" ? `（${o.reason.apps.join("、")}）` : ""}`
            : `✗ ${o.message}`;
  return <span className="w-72 shrink-0 truncate">{text}</span>;
}
