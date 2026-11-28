import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { type UpdateStatus, checkUpdate, exportDiagnostics, installUpdate } from "../../lib/api";

/** 更新の確認・適用と、診断ログの書き出し（外部への通信は更新の確認だけ）。 */
export function MaintenancePanel() {
  const { t } = useTranslation();
  const [update, setUpdate] = useState<UpdateStatus | string | null>(null);
  const [diag, setDiag] = useState<string | null>(null);
  const check = useMutation({
    mutationFn: checkUpdate,
    onSuccess: setUpdate,
    onError: (e) => setUpdate(String(e)),
  });
  const install = useMutation({ mutationFn: installUpdate, onError: (e) => setUpdate(String(e)) });
  const exp = useMutation({
    mutationFn: exportDiagnostics,
    onSuccess: (p) => setDiag(t("maintenance.exported", { path: p })),
    onError: (e) => setDiag(String(e)),
  });
  return (
    <section className="space-y-3" data-testid="maintenance">
      <h3 className="font-semibold">{t("maintenance.title")}</h3>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className="btn" disabled={check.isPending} onClick={() => check.mutate()}>
          {t("maintenance.checkUpdate")}
        </button>
        {update && typeof update !== "string" && update.kind === "available" && (
          <button
            type="button"
            className="btn btn-primary"
            disabled={install.isPending}
            onClick={() => {
              if (window.confirm(t("maintenance.installConfirm", { version: update.version }))) install.mutate();
            }}
          >
            {t("maintenance.install", { version: update.version })}
          </button>
        )}
      </div>
      {update && (
        <p role="status" className="text-xs">
          {typeof update === "string" ? update : t(`maintenance.update.${update.kind}`)}
        </p>
      )}
      <p className="text-xs text-[var(--muted)]">{t("maintenance.noTelemetry")}</p>
      <div className="space-y-1">
        <button type="button" className="btn" disabled={exp.isPending} onClick={() => exp.mutate()}>
          {t("maintenance.exportDiagnostics")}
        </button>
        <p className="text-xs text-[var(--muted)]">{t("maintenance.diagnosticsNote")}</p>
        {diag && (
          <p role="status" className="text-xs">
            {diag}
          </p>
        )}
      </div>
    </section>
  );
}
