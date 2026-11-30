import { QueryClient, QueryClientProvider, useQuery } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { AppsView } from "./features/apps/AppsView";
import { CategoryCards } from "./features/categories/CategoryCards";
import { CategoryView } from "./features/categories/CategoryView";
import { CleanupView } from "./features/cleanup/CleanupView";
import { DevCacheView } from "./features/dev/DevCacheView";
import { DuplicatesView } from "./features/duplicates/DuplicatesView";
import { SystemView } from "./features/system/SystemView";
import { HistoryView, QuarantineList } from "./features/history/HistoryView";
import { DriveList } from "./features/scan/DriveList";
import { ExploreView } from "./features/scan/ExploreView";
import { SettingsView } from "./features/settings/SettingsView";
import { SetupWizard } from "./features/settings/SetupWizard";
import { type AppInfo, getAppInfo, getSettings } from "./lib/api";
import { useCart } from "./store/cart";
import { useCleanupRun } from "./store/cleanupRun";
import { type View, useScanStore } from "./store/scan";

export function App() {
  const [client] = useState(
    () =>
      new QueryClient({
        defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
      }),
  );
  return (
    <QueryClientProvider client={client}>
      <Shell />
    </QueryClientProvider>
  );
}

const NAV: { view: View; icon: string }[] = [
  { view: "home", icon: "🏠" },
  { view: "explore", icon: "📊" },
  { view: "categories", icon: "🗂" },
  { view: "cleanup", icon: "🧹" },
  { view: "apps", icon: "📦" },
  { view: "duplicates", icon: "👯" },
  { view: "devcache", icon: "🛠" },
  { view: "system", icon: "⚙" },
  { view: "history", icon: "🕘" },
  { view: "settings", icon: "🔧" },
];

const IMPLEMENTED: View[] = [
  "home",
  "explore",
  "categories",
  "cleanup",
  "apps",
  "duplicates",
  "devcache",
  "system",
  "history",
  "settings",
];

function Shell() {
  const { t } = useTranslation();
  const info = useQuery({ queryKey: ["appInfo"], queryFn: getAppInfo });
  const settings = useQuery({ queryKey: ["settings"], queryFn: getSettings });
  const view = useScanStore((s) => s.view);
  const setView = useScanStore((s) => s.setView);
  const cartCount = useCart((s) => Object.keys(s.items).length);
  const closing = useCleanupRun((s) => s.closing);
  // 片付けの途中でウィンドウを閉じると、Rust 側が今の項目を終えるまで待ってから終了する。その間の表示
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    listen("cleanup-closing", () => useCleanupRun.getState().setClosing())
      .then((f) => {
        if (cancelled) f();
        else off = f;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  return (
    <div className="flex h-full">
      {/* 狭い幅ではアイコンのみ（PLAN.md「レスポンシブと見た目」） */}
      <nav
        aria-label={t("app.name")}
        className="flex w-14 shrink-0 flex-col gap-0.5 border-r border-[var(--border)] bg-[var(--surface)] p-2 lg:w-48"
      >
        <div className="mb-3 hidden px-2 lg:block">
          <h1 className="text-lg font-semibold">{t("app.name")}</h1>
          <p className="text-[10px] text-[var(--muted)]">{t("app.tagline")}</p>
        </div>
        {NAV.map((n) => (
          <button
            key={n.view}
            type="button"
            title={t(`nav.${n.view}`)}
            aria-current={view === n.view ? "page" : undefined}
            onClick={() => setView(n.view)}
            className={`flex items-center gap-2 rounded px-2 py-1.5 text-left text-sm ${
              view === n.view ? "bg-[var(--selected)] font-semibold" : "hover:bg-[var(--hover)]"
            }`}
          >
            <span aria-hidden="true">{n.icon}</span>
            <span className="hidden lg:inline">{t(`nav.${n.view}`)}</span>
            {n.view === "cleanup" && cartCount > 0 && (
              <span
                data-testid="cart-count"
                className="ml-auto rounded-full bg-[var(--accent)] px-1.5 text-[10px] text-[AccentColorText]"
              >
                {cartCount}
              </span>
            )}
          </button>
        ))}
      </nav>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex items-center justify-between border-b border-[var(--border)] bg-[var(--surface)] px-6 py-2">
          <h2 className="font-semibold">{t(`nav.${view}`)}</h2>
          {info.data && <ModeBadge mode={info.data.mode} />}
        </header>
        {info.data?.user.otherAccount && (
          <p
            data-testid="other-account"
            className="border-b border-[var(--border)] bg-[var(--surface)] px-6 py-2 text-sm"
          >
            {t("mode.otherAccount", {
              name: info.data.user.name,
              processName: info.data.user.processName,
            })}
          </p>
        )}
        {closing && (
          <p role="alert" className="border-b border-[var(--border)] bg-[var(--surface)] px-6 py-2 text-sm">
            {t("cleanup.closing")}
          </p>
        )}
        <main className="min-h-0 flex-1 overflow-auto p-6">
          {info.error && (
            <p role="alert" className="mb-3 text-[var(--color-risk-system)]">
              {t("error.loadInfo", { message: String(info.error) })}
            </p>
          )}
          {view === "home" && <Home info={info.data} />}
          {view === "explore" && <ExploreView />}
          {view === "categories" && <CategoryView />}
          {view === "cleanup" && <CleanupView />}
          {view === "apps" && <AppsView />}
          {view === "duplicates" && <DuplicatesView />}
          {view === "devcache" && <DevCacheView />}
          {view === "system" && <SystemView />}
          {view === "history" && <HistoryView />}
          {view === "settings" && settings.data && <SettingsView settings={settings.data} />}
          {!IMPLEMENTED.includes(view) && (
            <p className="text-[var(--muted)]">{t("common.comingSoon")}</p>
          )}
        </main>
      </div>
      {settings.data && !settings.data.wizardDone && <SetupWizard settings={settings.data} />}
    </div>
  );
}

function Home({ info }: { info: AppInfo | undefined }) {
  const { t } = useTranslation();
  return (
    <div className="max-w-6xl space-y-6">
      {info?.mode === "limited" && (
        <p className="rounded-md border border-[var(--border)] bg-[var(--surface)] p-3 text-sm">
          {t("mode.limitedHint")}
        </p>
      )}
      <section>
        <h3 className="mb-2 text-sm font-semibold">{t("home.drives")}</h3>
        <DriveList />
      </section>
      <section>
        <h3 className="mb-2 text-sm font-semibold">{t("home.categories")}</h3>
        <CategoryCards />
      </section>
      {/* 隔離中は容量がまだ空かないので、常に量と「今すぐ完全削除」を出す（PLAN.md「隔離」） */}
      <section>
        <h3 className="mb-2 text-sm font-semibold">{t("history.quarantine")}</h3>
        <QuarantineList />
      </section>
      {info && (
        <section className="text-xs text-[var(--muted)]">
          <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1">
            <dt>{t("home.dataDir")}</dt>
            <dd className="break-all font-mono">{info.dataDir}</dd>
            <dt>{t("home.logDir")}</dt>
            <dd className="break-all font-mono">{info.logDir}</dd>
          </dl>
          <p className="mt-1">{t("home.version", { version: info.version })}</p>
        </section>
      )}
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
