import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  listOperations,
  listQuarantine,
  operationEntries,
  purgeQuarantined,
  restoreQuarantined,
  undoSystemChange,
} from "../../lib/api";
import { formatBytes } from "../../lib/format";

/** 履歴・隔離：操作履歴、隔離中の対象と残り日数、復元・今すぐ完全削除。 */
export function HistoryView() {
  const { t } = useTranslation();
  return (
    <div className="max-w-5xl space-y-6">
      <section>
        <h3 className="mb-2 font-semibold">{t("history.quarantine")}</h3>
        <QuarantineList />
      </section>
      <section>
        <h3 className="mb-2 font-semibold">{t("history.operations")}</h3>
        <OperationList />
      </section>
    </div>
  );
}

export function QuarantineList() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["quarantine"], queryFn: listQuarantine });
  const [message, setMessage] = useState<string | null>(null);
  const refresh = () => {
    for (const k of ["quarantine", "operations", "detection", "children", "node"]) {
      void qc.invalidateQueries({ queryKey: [k] });
    }
  };
  const restore = useMutation({
    mutationFn: restoreQuarantined,
    onSuccess: () => {
      setMessage(t("history.restored"));
      refresh();
    },
    onError: (e) => setMessage(String(e)),
  });
  const purge = useMutation({
    mutationFn: purgeQuarantined,
    onSuccess: (freed) => {
      setMessage(t("history.purged", { bytes: formatBytes(freed) }));
      refresh();
    },
    onError: (e) => setMessage(String(e)),
  });

  const rows = q.data ?? [];
  const total = rows.reduce((s, r) => s + r.alloc, 0);
  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between">
        <p className="text-sm" data-testid="quarantine-total">
          {t("history.quarantineTotal", { bytes: formatBytes(total), count: rows.length })}
        </p>
        {rows.length > 0 && (
          <button
            type="button"
            className="btn"
            disabled={purge.isPending}
            onClick={() => {
              if (window.confirm(t("history.purgeAllConfirm"))) purge.mutate(null);
            }}
          >
            {t("history.purgeAll")}
          </button>
        )}
      </div>
      {message && (
        <p role="status" className="text-xs">
          {message}
        </p>
      )}
      <ul className="space-y-1 text-sm" data-testid="quarantine-list">
        {rows.map((r) => (
          <li key={r.entryId} className="flex items-center gap-2">
            <span aria-hidden="true">{r.isDir ? "📁" : "📄"}</span>
            <span className="min-w-0 flex-1 truncate font-mono text-xs" title={r.original}>
              {r.original}
            </span>
            <span className="w-20 text-right tabular-nums">{formatBytes(r.alloc)}</span>
            <span className="w-28 text-right text-xs text-[var(--muted)]">
              {t("history.daysLeft", { count: r.daysLeft })}
            </span>
            <button
              type="button"
              className="btn"
              disabled={restore.isPending}
              onClick={() => restore.mutate(r.entryId)}
            >
              {t("history.restore")}
            </button>
            <button
              type="button"
              className="btn"
              disabled={purge.isPending}
              onClick={() => {
                if (window.confirm(t("history.purgeOneConfirm"))) purge.mutate(r.entryId);
              }}
            >
              {t("history.purgeOne")}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

function OperationList() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const [undoMsg, setUndoMsg] = useState<string | null>(null);
  const undo = useMutation({
    mutationFn: undoSystemChange,
    onSuccess: () => {
      setUndoMsg(t("history.undone"));
      void qc.invalidateQueries({ queryKey: ["operations"] });
      void qc.invalidateQueries({ queryKey: ["systemStatus"] });
    },
    onError: (e) => setUndoMsg(String(e)),
  });
  const ops = useQuery({ queryKey: ["operations"], queryFn: () => listOperations(100) });
  const [open, setOpen] = useState<string | null>(null);
  const entries = useQuery({
    queryKey: ["operations", open],
    queryFn: () => operationEntries(open ?? ""),
    enabled: open !== null,
  });
  return (
    <>
    {undoMsg && (
      <p role="status" className="text-xs">
        {undoMsg}
      </p>
    )}
    <ul className="space-y-1 text-sm" data-testid="operation-list">
      {(ops.data ?? []).map((o) => (
        <li key={o.id}>
          <button
            type="button"
            className="flex w-full gap-3 text-left hover:underline"
            onClick={() => setOpen(open === o.id ? null : o.id)}
          >
            <span className="w-40 tabular-nums">{new Date(o.startedAt).toLocaleString("ja-JP")}</span>
            <span className="w-28">{t(`history.kind.${o.kind}`)}</span>
            <span>{t(`history.status.${o.status}`)}</span>
          </button>
          {open === o.id && (
            <ul className="ml-6 mt-1 space-y-0.5 text-xs">
              {(entries.data ?? []).map((e) => (
                <li key={e.id} className="flex gap-2">
                  <span className="w-20">{t(`history.result.${e.result}`)}</span>
                  <span className="min-w-0 flex-1 truncate font-mono">{e.target}</span>
                  {e.reason && <span className="text-[var(--muted)]">{e.reason}</span>}
                  {e.method === "setting" && e.result === "done" && (
                    <button
                      type="button"
                      className="btn text-xs"
                      disabled={undo.isPending}
                      onClick={() => {
                        if (window.confirm(t("history.undoConfirm"))) undo.mutate(e.id);
                      }}
                    >
                      {t("history.undo")}
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </li>
      ))}
    </ul>
    </>
  );
}
