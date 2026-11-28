import { useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { type VolumeInfo, getVolumes, loadCachedScans } from "../../lib/api";
import { formatBytes, formatCount, formatDuration, percent } from "../../lib/format";
import { type DriveScan, useScanStore } from "../../store/scan";

export function DriveList() {
  const { t } = useTranslation();
  const { data, error, isPending } = useQuery({ queryKey: ["volumes"], queryFn: getVolumes });
  const addCached = useScanStore((s) => s.addCached);
  // 前回の結果を読み込む（管理者なら USN で最新に追いつく）
  const cached = useQuery({ queryKey: ["cachedScans"], queryFn: loadCachedScans, staleTime: Infinity });
  useEffect(() => {
    if (cached.data) addCached(cached.data);
  }, [cached.data, addCached]);

  if (isPending) return <p className="text-[var(--muted)]">{t("common.loading")}</p>;
  if (error) return <p role="alert">{t("error.generic", { message: String(error) })}</p>;
  if (data.length === 0) return <p>{t("home.noDrives")}</p>;

  return (
    <ul className="grid gap-3 [grid-template-columns:repeat(auto-fill,minmax(320px,1fr))]">
      {data.map((v) => (
        <DriveCard key={v.root} volume={v} />
      ))}
    </ul>
  );
}

function DriveCard({ volume: v }: { volume: VolumeInfo }) {
  const { t } = useTranslation();
  const scan = useScanStore((s) => s.scans[v.root]);
  const start = useScanStore((s) => s.start);
  const cancel = useScanStore((s) => s.cancel);
  const open = useScanStore((s) => s.open);
  const used = v.total - v.free;
  const usedPct = percent(used, v.total);
  const title = v.label ? `${v.label} (${v.root.slice(0, 2)})` : v.root.slice(0, 2);

  return (
    <li
      className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4"
      data-testid={`drive-${v.root.slice(0, 1)}`}
    >
      <div className="flex items-baseline justify-between gap-2">
        <h3 className="font-semibold">{title}</h3>
        <span className="text-xs text-[var(--muted)]">
          {v.fileSystem}
          {v.isSystem && ` · ${t("drive.system")}`}
          {v.kind === "removable" && ` · ${t("drive.removable")}`}
        </span>
      </div>
      <div
        className="mt-2 h-2 overflow-hidden rounded bg-[var(--border)]"
        role="meter"
        aria-label={t("drive.usage")}
        aria-valuenow={Math.round(usedPct)}
        aria-valuemin={0}
        aria-valuemax={100}
      >
        <div className="h-full bg-[var(--accent)]" style={{ width: `${usedPct}%` }} />
      </div>
      <p className="mt-1 flex justify-between text-xs text-[var(--muted)]">
        <span>{t("drive.used", { used: formatBytes(used), total: formatBytes(v.total) })}</span>
        <span>{t("drive.free", { free: formatBytes(v.free) })}</span>
      </p>
      {scan && <ScanStatus scan={scan} />}
      <div className="mt-3 flex gap-2">
        {scan?.running ? (
          <button type="button" className="btn" onClick={() => void cancel(v.root)}>
            {t("drive.cancel")}
          </button>
        ) : (
          <button type="button" className="btn btn-primary" onClick={() => void start(v.root)}>
            {scan ? t("drive.rescan") : t("drive.scan")}
          </button>
        )}
        {scan && scan.scanId >= 0 && (
          <button type="button" className="btn" onClick={() => open(v.root)}>
            {t("drive.open")}
          </button>
        )}
      </div>
    </li>
  );
}

function ScanStatus({ scan }: { scan: DriveScan }) {
  const { t } = useTranslation();
  if (scan.error) {
    return (
      <p role="alert" className="mt-2 text-sm">
        {t("error.generic", { message: scan.error })}
      </p>
    );
  }
  if (scan.running) {
    const p = scan.progress;
    return (
      <p className="mt-2 text-sm" aria-live="polite">
        {p
          ? t("drive.progress", {
              files: formatCount(p.files),
              bytes: formatBytes(p.bytes),
              elapsed: formatDuration(p.elapsedMs),
            })
          : t("drive.scanning")}
      </p>
    );
  }
  const s = scan.summary;
  if (!s) return null;
  if (s.state === "cancelled") return <p className="mt-2 text-sm">{t("drive.cancelled")}</p>;
  if (s.state === "failed") return <p className="mt-2 text-sm">{t("drive.failed")}</p>;
  return (
    <div className="mt-2 space-y-0.5 text-sm">
      {scan.cached ? (
        <p>
          {t(scan.cached.fresh ? "drive.cachedFresh" : "drive.cachedStale", {
            files: formatCount(s.totals.files),
            bytes: formatBytes(s.totals.alloc),
            date: new Date(scan.cached.savedAt).toLocaleString("ja-JP"),
          })}
        </p>
      ) : (
        <p>
          {t("drive.done", {
            files: formatCount(s.totals.files),
            bytes: formatBytes(s.totals.alloc),
            elapsed: formatDuration(s.elapsedMs),
          })}
          <span className="ml-1 text-xs text-[var(--muted)]">（{t(`drive.method.${s.method}`)}）</span>
        </p>
      )}
      {scan.unaccounted != null && (
        <p className="text-xs text-[var(--muted)]">
          {t("drive.unaccounted", { bytes: formatBytes(scan.unaccounted) })}
        </p>
      )}
      {s.errors > 0 && (
        <p className="text-xs text-[var(--muted)]">{t("drive.errors", { count: s.errors })}</p>
      )}
    </div>
  );
}
