import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { type Settings, getProtections, saveSettings } from "../../lib/api";
import { MaintenancePanel } from "./MaintenancePanel";
import { FolderListEditor, ProtectionTester } from "./ProtectionEditor";

export function SettingsView({ settings }: { settings: Settings }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const [draft, setDraft] = useState(settings);
  const protections = useQuery({ queryKey: ["protections"], queryFn: getProtections });
  const save = useMutation({
    mutationFn: (s: Settings) => saveSettings(s),
    onSuccess: (s) => {
      qc.setQueryData(["settings"], s);
      setDraft(s);
      void qc.invalidateQueries({ queryKey: ["protections"] });
      void qc.invalidateQueries({ queryKey: ["detection"] });
    },
  });
  const dirty = JSON.stringify(draft) !== JSON.stringify(settings);

  return (
    <div className="max-w-3xl space-y-6">
      <section className="space-y-2">
        <h3 className="font-semibold">{t("settings.protection")}</h3>
        <p className="text-xs text-[var(--muted)]">{t("wizard.always")}</p>
        <ul className="space-y-1 text-sm">
          {(protections.data ?? []).map((p) => (
            <li key={p.path} className="flex gap-2">
              <span aria-hidden="true">🔒</span>
              <span className="min-w-0 flex-1 truncate font-mono">{p.path}</span>
              <span className="text-xs text-[var(--muted)]">{t(`protect.${p.kind}`)}</span>
            </li>
          ))}
        </ul>
        <FolderListEditor
          label={t("settings.workFolders")}
          folders={draft.workFolders}
          onChange={(workFolders) => setDraft({ ...draft, workFolders })}
          testId="settings-work"
        />
        <FolderListEditor
          label={t("settings.unprotected")}
          folders={draft.unprotected}
          onChange={(unprotected) => setDraft({ ...draft, unprotected })}
          testId="settings-unprotected"
        />
        <p className="text-xs text-[var(--muted)]">{t("settings.unprotectedHint")}</p>
        <FolderListEditor
          label={t("settings.dupAllowed")}
          folders={draft.dupAllowedFolders}
          onChange={(dupAllowedFolders) => setDraft({ ...draft, dupAllowedFolders })}
          testId="settings-dup-allowed"
        />
        <p className="text-xs text-[var(--muted)]">{t("settings.dupAllowedHint")}</p>
        <ProtectionTester />
      </section>

      <section className="space-y-2">
        <h3 className="font-semibold">{t("settings.behavior")}</h3>
        <label className="flex items-center gap-2 text-sm">
          {t("settings.quarantineDays")}
          <input
            type="number"
            min={1}
            max={90}
            className="input w-20"
            value={draft.quarantineDays}
            onChange={(e) => setDraft({ ...draft, quarantineDays: Number(e.target.value) })}
          />
        </label>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            checked={draft.quarantineSafeItems}
            onChange={(e) => setDraft({ ...draft, quarantineSafeItems: e.target.checked })}
          />
          {t("settings.quarantineSafe")}
        </label>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            checked={draft.includeOtherUsers}
            onChange={(e) => setDraft({ ...draft, includeOtherUsers: e.target.checked })}
          />
          {t("settings.otherUsers")}
        </label>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            checked={draft.allowSystemOnManaged}
            onChange={(e) => setDraft({ ...draft, allowSystemOnManaged: e.target.checked })}
          />
          {t("settings.allowManaged")}
        </label>
      </section>

      {save.error && <p role="alert">{t("error.generic", { message: String(save.error) })}</p>}
      <button
        type="button"
        className="btn btn-primary"
        disabled={!dirty || save.isPending}
        onClick={() => save.mutate(draft)}
      >
        {t("settings.save")}
      </button>
      <MaintenancePanel />
    </div>
  );
}
