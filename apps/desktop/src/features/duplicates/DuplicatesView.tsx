import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  type DupEvent,
  type DupGroup,
  cancelDuplicates,
  findDuplicates,
  getSettings,
  saveSettings,
} from "../../lib/api";
import { formatBytes, formatCount } from "../../lib/format";
import { cartKey, useCart } from "../../store/cart";
import { useScanStore } from "../../store/scan";

export type Strategy = "keepProtected" | "keepOldest" | "deleteDownloads";

/**
 * 消すものに true を付ける（Rust の sweeper_dupes::auto_select と同じ規則）。
 * 保護フォルダ内のものは選ばず、どの軸でも必ず 1 つは残す。
 */
export function autoSelect(g: DupGroup, s: Strategy): boolean[] {
  const n = g.files.length;
  if (n < 2) return g.files.map(() => false);
  let oldest = 0;
  g.files.forEach((f, i) => {
    const o = g.files[oldest];
    const key = (x: typeof f) => [x.modified ?? Number.MAX_SAFE_INTEGER, x.path.length] as const;
    if (o) {
      const [a1, a2] = key(f);
      const [b1, b2] = key(o);
      if (a1 < b1 || (a1 === b1 && a2 < b2)) oldest = i;
    }
  });
  let sel: boolean[];
  if (s === "keepProtected") {
    const p = g.files.findIndex((f) => f.protected);
    const keep = p >= 0 ? p : oldest;
    sel = g.files.map((f, i) => i !== keep && !f.protected);
  } else if (s === "keepOldest") {
    sel = g.files.map((_, i) => i !== oldest);
  } else {
    sel = g.files.map((f) => f.inDownloads);
  }
  sel = sel.map((x, i) => x && !g.files[i]?.protected);
  if (sel.every(Boolean)) sel[oldest] = false;
  return sel;
}

/** ファイルの入っているフォルダ（ドライブ直下なら null。ドライブ直下は許可できない）。 */
export function parentFolder(path: string): string | null {
  const i = path.lastIndexOf("\\");
  if (i <= 2) return null;
  return path.slice(0, i);
}

/** `path` が `folder` と同じか、その配下か（大小文字無視・要素単位）。 */
export function isUnder(path: string, folder: string): boolean {
  const p = path.toLowerCase();
  const f = folder.toLowerCase().replace(/\\+$/, "");
  return p === f || p.startsWith(`${f}\\`);
}

/**
 * フォルダを「重複の削除を許可」したあとのグループ：そのフォルダ内の保護を許可済みにし、
 * フォルダ内のものを選ぶ（ほかの選択はそのまま）。全部が選ばれたら、いちばん古いものを残す。
 */
export function applyAllowedFolder(
  groups: DupGroup[],
  sel: Record<string, boolean[]>,
  folder: string,
): { groups: DupGroup[]; sel: Record<string, boolean[]> } {
  const nextSel = { ...sel };
  const nextGroups = groups.map((g) => {
    if (!g.files.some((f) => isUnder(f.path, folder))) return g;
    const files = g.files.map((f) =>
      f.protected && isUnder(f.path, folder) ? { ...f, protected: false, allowed: true } : f,
    );
    const cur = sel[g.hash] ?? files.map(() => false);
    const next = files.map((f, i) => Boolean(cur[i]) || (isUnder(f.path, folder) && !f.protected));
    if (next.every(Boolean)) {
      const keep = autoSelect({ ...g, files }, "keepOldest").findIndex((x) => !x);
      next[keep >= 0 ? keep : 0] = false;
    }
    nextSel[g.hash] = next;
    return { ...g, files };
  });
  return { groups: nextGroups, sel: nextSel };
}

type Phase =
  | { kind: "idle" }
  | { kind: "running"; progress: Extract<DupEvent, { kind: "progress" }> | null }
  | { kind: "done"; groups: DupGroup[] };

/** 重複ファイル：無駄に使っている容量の順にグループ表示。グループの全部は選べない。 */
export function DuplicatesView() {
  const { t } = useTranslation();
  const scans = useScanStore((s) => s.scans);
  const ready = Object.values(scans).filter((s) => s.scanId >= 0 && !s.running);
  const [scanId, setScanId] = useState<number | null>(null);
  const [minMb, setMinMb] = useState(1);
  const [phase, setPhase] = useState<Phase>({ kind: "idle" });
  const [strategy, setStrategy] = useState<Strategy>("keepProtected");
  const [sel, setSel] = useState<Record<string, boolean[]>>({});
  const add = useCart((s) => s.add);
  const setView = useScanStore((s) => s.setView);
  const chosen = scanId ?? ready[0]?.scanId ?? null;
  const qc = useQueryClient();
  const settings = useQuery({ queryKey: ["settings"], queryFn: getSettings });

  // 保護フォルダ内の重複を、フォルダ単位で消せるようにする（設定に保存。ADR-0010）
  const allowFolder = async (folder: string) => {
    const s = settings.data ?? (await getSettings());
    if (!window.confirm(t("dupes.allowConfirm", { folder }))) return;
    try {
      const saved = await saveSettings({ ...s, dupAllowedFolders: [...s.dupAllowedFolders, folder] });
      qc.setQueryData(["settings"], saved);
    } catch (err: unknown) {
      window.alert(String(err));
      return;
    }
    if (phase.kind !== "done") return;
    const next = applyAllowedFolder(phase.groups, sel, folder);
    setPhase({ kind: "done", groups: next.groups });
    setSel(next.sel);
  };

  const start = () => {
    if (chosen == null) return;
    setPhase({ kind: "running", progress: null });
    void findDuplicates(chosen, minMb * 1024 * 1024, (e) => {
      if (e.kind === "progress") setPhase({ kind: "running", progress: e });
      else {
        setPhase({ kind: "done", groups: e.groups });
        setSel(Object.fromEntries(e.groups.map((g) => [g.hash, autoSelect(g, strategy)])));
      }
    }).catch((err: unknown) => {
      window.alert(String(err));
      setPhase({ kind: "idle" });
    });
  };

  if (ready.length === 0) return <p className="text-[var(--muted)]">{t("dupes.needScan")}</p>;

  const groups = phase.kind === "done" ? phase.groups : [];
  const selectedBytes = groups.reduce((s, g) => s + (sel[g.hash] ?? []).filter(Boolean).length * g.size, 0);

  return (
    <div className="max-w-6xl space-y-4">
      <div className="flex flex-wrap items-center gap-3 text-sm">
        <label className="flex items-center gap-1">
          {t("dupes.drive")}
          <select className="input" value={chosen ?? ""} onChange={(e) => setScanId(Number(e.target.value))}>
            {ready.map((s) => (
              <option key={s.scanId} value={s.scanId}>
                {s.root}
              </option>
            ))}
          </select>
        </label>
        <label className="flex items-center gap-1">
          {t("dupes.minSize")}
          <input type="number" min={1} className="input w-20" value={minMb} onChange={(e) => setMinMb(Math.max(1, Number(e.target.value)))} />
          MB
        </label>
        {phase.kind === "running" ? (
          <button type="button" className="btn" onClick={() => void cancelDuplicates()}>
            {t("drive.cancel")}
          </button>
        ) : (
          <button type="button" className="btn btn-primary" onClick={start}>
            {t("dupes.find")}
          </button>
        )}
      </div>
      {phase.kind === "running" && (
        <p aria-live="polite" className="text-sm">
          {phase.progress
            ? t("dupes.progress", {
                stage: phase.progress.stage,
                candidates: formatCount(phase.progress.candidates),
                hashed: formatCount(phase.progress.hashed),
                bytes: formatBytes(phase.progress.hashedBytes),
              })
            : t("drive.scanning")}
        </p>
      )}
      {phase.kind === "done" && (
        <>
          <div className="flex flex-wrap items-center gap-3 text-sm">
            <span data-testid="dupes-summary">
              {t("dupes.summary", {
                groups: formatCount(groups.length),
                wasted: formatBytes(groups.reduce((s, g) => s + g.wasted, 0)),
              })}
            </span>
            <label className="flex items-center gap-1">
              {t("dupes.strategy")}
              <select
                className="input"
                value={strategy}
                onChange={(e) => {
                  const s = e.target.value as Strategy;
                  setStrategy(s);
                  setSel(Object.fromEntries(groups.map((g) => [g.hash, autoSelect(g, s)])));
                }}
              >
                {(["keepProtected", "keepOldest", "deleteDownloads"] as const).map((s) => (
                  <option key={s} value={s}>
                    {t(`dupes.strategies.${s}`)}
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              className="btn btn-primary ml-auto"
              disabled={selectedBytes === 0}
              onClick={() => {
                add(
                  groups.flatMap((g) =>
                    g.files
                      .filter((_, i) => sel[g.hash]?.[i])
                      .map((f) => {
                        const entry = { kind: "duplicate" as const, hash: g.hash, path: f.path };
                        return { key: cartKey(entry), entry, label: t("dupes.label"), path: f.path, alloc: g.size };
                      }),
                  ),
                );
                setView("cleanup");
              }}
            >
              {t("dupes.addToCart", { bytes: formatBytes(selectedBytes) })}
            </button>
          </div>
          <ul className="space-y-3" data-testid="dupes-groups">
            {groups.map((g) => (
              <li key={g.hash} className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-3" data-testid="dup-group">
                <p className="mb-1 text-xs text-[var(--muted)]">
                  {t("dupes.group", { count: g.files.length, size: formatBytes(g.size), wasted: formatBytes(g.wasted) })}
                </p>
                <ul className="space-y-0.5 text-sm">
                  {g.files.map((f, i) => {
                    const cur = sel[g.hash] ?? [];
                    const checked = Boolean(cur[i]);
                    // 残りが 1 つになる選択はできない（必ず 1 つ残す）。保護フォルダ内は許可するまで選べない
                    const remaining = cur.filter((x) => !x).length;
                    const lockLast = !checked && (remaining <= 1 || f.protected);
                    const folder = f.protected ? parentFolder(f.path) : null;
                    return (
                      <li key={f.path} className="flex items-center gap-2">
                        <input
                          type="checkbox"
                          aria-label={f.path}
                          title={f.protected ? t("dupes.protectedHint") : undefined}
                          checked={checked}
                          disabled={lockLast}
                          onChange={() => {
                            const next = [...cur];
                            next[i] = !checked;
                            setSel({ ...sel, [g.hash]: next });
                          }}
                        />
                        <span className="min-w-0 flex-1 truncate font-mono text-xs" title={f.path}>
                          {f.path}
                        </span>
                        {f.protected && <span className="text-xs">🔒 {t("dupes.protected")}</span>}
                        {folder && (
                          <button type="button" className="btn text-xs" onClick={() => void allowFolder(folder)}>
                            {t("dupes.allowFolder")}
                          </button>
                        )}
                        {f.allowed && <span className="text-xs">✓ {t("dupes.allowed")}</span>}
                        {f.inDownloads && <span className="text-xs text-[var(--muted)]">{t("dupes.downloads")}</span>}
                        <span className="w-24 text-right text-xs tabular-nums">
                          {f.modified ? new Date(f.modified).toLocaleDateString("ja-JP") : "—"}
                        </span>
                      </li>
                    );
                  })}
                </ul>
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
