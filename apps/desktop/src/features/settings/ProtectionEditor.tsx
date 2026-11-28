import { useState } from "react";
import { useTranslation } from "react-i18next";
import { checkProtection } from "../../lib/api";

/** フォルダのパスの一覧を編集する（業務フォルダ・保護を外すフォルダ）。 */
export function FolderListEditor({
  label,
  folders,
  onChange,
  testId,
}: {
  label: string;
  folders: string[];
  onChange: (v: string[]) => void;
  testId: string;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);

  const add = () => {
    const v = draft.trim();
    // ドライブから始まる絶対パスだけ（相対パスや UNC はここでは受け付けない）
    if (!/^[A-Za-z]:[\\/]/.test(v)) {
      setError(t("settings.invalidPath"));
      return;
    }
    if (!folders.some((f) => f.toLowerCase() === v.toLowerCase())) onChange([...folders, v]);
    setDraft("");
    setError(null);
  };

  return (
    <fieldset className="space-y-2" data-testid={testId}>
      <legend className="text-sm font-semibold">{label}</legend>
      <ul className="space-y-1">
        {folders.map((f) => (
          <li key={f} className="flex items-center gap-2 text-sm">
            <span className="min-w-0 flex-1 truncate font-mono">{f}</span>
            <button
              type="button"
              className="btn"
              onClick={() => onChange(folders.filter((x) => x !== f))}
            >
              {t("settings.remove")}
            </button>
          </li>
        ))}
      </ul>
      <div className="flex gap-2">
        <input
          className="input flex-1 font-mono"
          placeholder="D:\\Work"
          aria-label={label}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && add()}
        />
        <button type="button" className="btn" onClick={add}>
          {t("settings.add")}
        </button>
      </div>
      {error && (
        <p role="alert" className="text-xs">
          {error}
        </p>
      )}
    </fieldset>
  );
}

/** パスが保護に当たるかを試す（確認用）。 */
export function ProtectionTester() {
  const { t } = useTranslation();
  const [path, setPath] = useState("");
  const [result, setResult] = useState<string | null | undefined>(undefined);
  return (
    <div className="space-y-1">
      <div className="flex gap-2">
        <input
          className="input flex-1 font-mono"
          aria-label={t("settings.testPath")}
          placeholder={t("settings.testPath")}
          value={path}
          onChange={(e) => setPath(e.target.value)}
        />
        <button
          type="button"
          className="btn"
          onClick={() =>
            void checkProtection(path)
              .then(setResult)
              .catch((e: unknown) => setResult(String(e)))
          }
        >
          {t("settings.test")}
        </button>
      </div>
      {result !== undefined && (
        <p className="text-xs" data-testid="protection-result">
          {result === null ? t("settings.notProtected") : `🔒 ${result}`}
        </p>
      )}
    </div>
  );
}
