import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { type Settings, getProtections, saveSettings } from "../../lib/api";
import { FolderListEditor } from "./ProtectionEditor";

/** 初回起動の保護設定ウィザード（PLAN.md「安全設計 5」）。済むまで他の操作はできない。 */
export function SetupWizard({ settings }: { settings: Settings }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const protections = useQuery({ queryKey: ["protections"], queryFn: getProtections });
  const [work, setWork] = useState(settings.workFolders);
  const [step, setStep] = useState<1 | 2>(1);
  const save = useMutation({
    mutationFn: () => saveSettings({ ...settings, workFolders: work, wizardDone: true }),
    onSuccess: (s) => {
      qc.setQueryData(["settings"], s);
      void qc.invalidateQueries({ queryKey: ["protections"] });
      void qc.invalidateQueries({ queryKey: ["detection"] });
    },
  });

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="wizard-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
    >
      <div className="max-h-full w-full max-w-2xl space-y-4 overflow-auto rounded-xl bg-[var(--surface)] p-6 shadow-xl">
        <h2 id="wizard-title" className="text-lg font-semibold">
          {t("wizard.title")}
        </h2>
        {step === 1 ? (
          <>
            <p className="text-sm">{t("wizard.intro")}</p>
            <h3 className="text-sm font-semibold">{t("wizard.detected")}</h3>
            {protections.isPending ? (
              <p className="text-sm text-[var(--muted)]">{t("common.loading")}</p>
            ) : (
              <ul className="space-y-1 text-sm" data-testid="wizard-detected">
                {(protections.data ?? []).map((p) => (
                  <li key={p.path} className="flex gap-2">
                    <span aria-hidden="true">🔒</span>
                    <span className="min-w-0 flex-1 truncate font-mono" title={p.path}>
                      {p.path}
                    </span>
                    <span className="shrink-0 text-xs text-[var(--muted)]">
                      {t(`protect.${p.kind}`)}・{p.source}
                    </span>
                  </li>
                ))}
              </ul>
            )}
            <p className="text-xs text-[var(--muted)]">{t("wizard.always")}</p>
            <div className="flex justify-end">
              <button type="button" className="btn btn-primary" onClick={() => setStep(2)}>
                {t("wizard.next")}
              </button>
            </div>
          </>
        ) : (
          <>
            <p className="text-sm">{t("wizard.workIntro")}</p>
            <FolderListEditor
              label={t("settings.workFolders")}
              folders={work}
              onChange={setWork}
              testId="wizard-work"
            />
            {save.error && <p role="alert">{t("error.generic", { message: String(save.error) })}</p>}
            <div className="flex justify-between">
              <button type="button" className="btn" onClick={() => setStep(1)}>
                {t("wizard.back")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={save.isPending}
                onClick={() => save.mutate()}
              >
                {t("wizard.finish")}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
