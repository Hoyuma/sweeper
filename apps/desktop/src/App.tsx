import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { type AppInfo, getAppInfo } from "./lib/api";

type State =
  | { kind: "loading" }
  | { kind: "ready"; info: AppInfo }
  | { kind: "error"; message: string };

export function App() {
  const { t } = useTranslation();
  const [state, setState] = useState<State>({ kind: "loading" });

  useEffect(() => {
    let alive = true;
    getAppInfo()
      .then((info) => alive && setState({ kind: "ready", info }))
      .catch((e: unknown) => alive && setState({ kind: "error", message: String(e) }));
    return () => {
      alive = false;
    };
  }, []);

  return (
    <div className="flex h-full flex-col">
      <header className="flex items-center justify-between border-b border-[var(--border)] bg-[var(--surface)] px-6 py-3">
        <div>
          <h1 className="text-lg font-semibold">{t("app.name")}</h1>
          <p className="text-xs text-[var(--muted)]">{t("app.tagline")}</p>
        </div>
        {state.kind === "ready" && <ModeBadge mode={state.info.mode} />}
      </header>

      <main className="flex-1 overflow-auto p-6">
        {state.kind === "loading" && <p className="text-[var(--muted)]">{t("common.loading")}</p>}
        {state.kind === "error" && (
          <p role="alert" className="text-[var(--color-risk-system)]">
            {t("error.loadInfo", { message: state.message })}
          </p>
        )}
        {state.kind === "ready" && (
          <section className="max-w-2xl space-y-4">
            {state.info.mode === "limited" && (
              <p className="rounded-md border border-[var(--border)] bg-[var(--surface)] p-3 text-sm">
                {t("mode.limitedHint")}
              </p>
            )}
            <p>{t("home.placeholder")}</p>
            <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm text-[var(--muted)]">
              <dt>{t("home.dataDir")}</dt>
              <dd className="break-all font-mono">{state.info.dataDir}</dd>
              <dt>{t("home.logDir")}</dt>
              <dd className="break-all font-mono">{state.info.logDir}</dd>
            </dl>
            <p className="text-xs text-[var(--muted)]">
              {t("home.version", { version: state.info.version })}
            </p>
          </section>
        )}
      </main>
    </div>
  );
}

function ModeBadge({ mode }: { mode: AppInfo["mode"] }) {
  const { t } = useTranslation();
  // 色だけに頼らず、記号と文字を併記する（PLAN.md「レスポンシブと見た目」）
  const icon = mode === "elevated" ? "🛡" : "ⓘ";
  return (
    <span
      data-testid="mode-badge"
      className="rounded-full border border-[var(--border)] px-3 py-1 text-xs"
    >
      <span aria-hidden="true">{icon} </span>
      {t(`mode.${mode}`)}
    </span>
  );
}
