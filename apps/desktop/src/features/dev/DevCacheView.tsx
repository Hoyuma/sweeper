import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { type DevProjectRow, type ToolOutput, findDevProjects, listDevTools, runDevTool } from "../../lib/api";
import { formatBytes } from "../../lib/format";
import { cartKey, useCart } from "../../store/cart";
import { useScanStore } from "../../store/scan";
import { RiskBadge } from "../categories/RiskBadge";

/** 開発キャッシュ：ツールの公式コマンドと、プロジェクトごとの再生成物（長く触っていないものから）。 */
export function DevCacheView() {
  const { t } = useTranslation();
  return (
    <div className="max-w-6xl space-y-6">
      <section>
        <h3 className="mb-2 font-semibold">{t("dev.tools")}</h3>
        <ToolList />
      </section>
      <section>
        <h3 className="mb-2 font-semibold">{t("dev.projects")}</h3>
        <ProjectList />
      </section>
    </div>
  );
}

function ToolList() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const tools = useQuery({ queryKey: ["devTools"], queryFn: listDevTools, staleTime: 60_000 });
  const [out, setOut] = useState<Record<string, ToolOutput | string>>({});
  const run = useMutation({
    mutationFn: runDevTool,
    onSuccess: (o, id) => {
      setOut((m) => ({ ...m, [id]: o }));
      void qc.invalidateQueries({ queryKey: ["devTools"] });
      void qc.invalidateQueries({ queryKey: ["operations"] });
    },
    onError: (e, id) => setOut((m) => ({ ...m, [id]: String(e) })),
  });
  if (tools.isPending) return <p className="text-[var(--muted)]">{t("common.loading")}</p>;
  return (
    <ul className="space-y-2" data-testid="dev-tools">
      {(tools.data ?? []).map((tool) => {
        const o = out[tool.id];
        return (
          <li key={tool.id} className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-3" data-testid={`tool-${tool.id}`}>
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-medium">{tool.name}</span>
              <RiskBadge risk={tool.risk} />
              <code className="text-xs text-[var(--muted)]">
                {tool.exe} {tool.args.join(" ")}
              </code>
              <span className="ml-auto tabular-nums">{tool.cacheBytes != null ? formatBytes(tool.cacheBytes) : "—"}</span>
              <button
                type="button"
                className="btn"
                disabled={!tool.ready || run.isPending}
                onClick={() => {
                  if (window.confirm(t("dev.runConfirm", { cmd: `${tool.exe} ${tool.args.join(" ")}` }))) run.mutate(tool.id);
                }}
              >
                {!tool.installed ? t("dev.notInstalled") : tool.ready ? t("dev.run") : t("dev.notReady")}
              </button>
            </div>
            <p className="mt-1 text-xs">{tool.explain}</p>
            {tool.installed && !tool.ready && (
              <p className="mt-1 text-xs text-[var(--muted)]" data-testid="tool-not-ready">
                {t("dev.notReadyHint")}{" "}
                <button type="button" className="underline" onClick={() => void qc.invalidateQueries({ queryKey: ["devTools"] })}>
                  {t("dev.recheck")}
                </button>
              </p>
            )}
            {o && (
              <pre className="mt-2 max-h-40 overflow-auto rounded bg-[var(--bg)] p-2 text-[11px]" data-testid="tool-output">
                {typeof o === "string" ? o : `${o.success ? "✓" : "✗"} ${o.timedOut ? t("dev.timedOut") : ""}\n${o.output}`}
              </pre>
            )}
          </li>
        );
      })}
    </ul>
  );
}

function ProjectList() {
  const { t } = useTranslation();
  const projects = useQuery({ queryKey: ["devProjects"], queryFn: findDevProjects });
  const add = useCart((s) => s.add);
  const setView = useScanStore((s) => s.setView);
  const [picked, setPicked] = useState<Set<string> | null>(null);
  const rows = projects.data ?? [];
  const sel = picked ?? new Set(rows.filter((r) => r.preselect).map((r) => r.path));
  if (projects.isPending) return <p className="text-[var(--muted)]">{t("common.loading")}</p>;
  if (rows.length === 0) return <p className="text-sm text-[var(--muted)]">{t("dev.noProjects")}</p>;
  const toCart = (r: DevProjectRow) => {
    const entry = { kind: "dev" as const, path: r.path };
    return { key: cartKey(entry), entry, label: `${r.projectName}（${t(`dev.kind.${r.kind}`)}）`, path: r.path, alloc: r.alloc };
  };
  return (
    <div className="space-y-2">
      <p className="text-xs text-[var(--muted)]">{t("dev.projectsHint")}</p>
      <table className="w-full text-sm" data-testid="dev-projects">
        <thead>
          <tr className="text-left text-xs text-[var(--muted)]">
            <th className="w-8" />
            <th>{t("dev.col.project")}</th>
            <th>{t("dev.col.kind")}</th>
            <th className="text-right">{t("dev.col.lastModified")}</th>
            <th className="text-right">{t("dev.col.size")}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.path} className="border-t border-[var(--border)]">
              <td>
                <input
                  type="checkbox"
                  aria-label={r.path}
                  checked={sel.has(r.path)}
                  onChange={() => {
                    const next = new Set(sel);
                    if (next.has(r.path)) next.delete(r.path);
                    else next.add(r.path);
                    setPicked(next);
                  }}
                />
              </td>
              <td className="py-1">
                <div className="font-medium">{r.projectName}</div>
                <div className="truncate font-mono text-xs text-[var(--muted)]" title={r.projectDir}>
                  {r.projectDir}
                </div>
              </td>
              <td className="text-xs">
                {t(`dev.kind.${r.kind}`)} {r.risk !== "safe" && <RiskBadge risk={r.risk} />}
              </td>
              <td className="text-right text-xs tabular-nums">
                {r.lastModified ? new Date(r.lastModified).toLocaleDateString("ja-JP") : "—"}
              </td>
              <td className="text-right tabular-nums">{formatBytes(r.alloc)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <button
        type="button"
        className="btn btn-primary"
        disabled={sel.size === 0}
        onClick={() => {
          add(rows.filter((r) => sel.has(r.path)).map(toCart));
          setView("cleanup");
        }}
      >
        {t("dev.addToCart", { count: sel.size })}
      </button>
    </div>
  );
}
