import { useTranslation } from "react-i18next";
import { formatBytes } from "../../lib/format";
import { useScanStore } from "../../store/scan";
import { RiskBadge } from "./RiskBadge";
import { useDetection } from "./useDetection";

/** ホームのカテゴリカード（回収量の大きい順・リスクバッジ付き）。 */
export function CategoryCards() {
  const { t } = useTranslation();
  const { data, isPending, error, refetch, isFetching } = useDetection();
  const openCategory = useScanStore((s) => s.openCategory);

  if (isPending) return <p className="text-[var(--muted)]">{t("categories.detecting")}</p>;
  if (error) return <p role="alert">{t("error.generic", { message: String(error) })}</p>;

  const total = data.categories.reduce((s, c) => s + c.reclaimable, 0);
  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <p className="text-sm">
          {t("categories.total")}{" "}
          <strong data-testid="reclaimable-total" className="text-lg">
            {formatBytes(total)}
          </strong>
        </p>
        <button type="button" className="btn" onClick={() => void refetch()} disabled={isFetching}>
          {isFetching ? t("categories.detecting") : t("categories.redetect")}
        </button>
      </div>
      {data.categories.length === 0 ? (
        <p className="text-sm text-[var(--muted)]">{t("categories.none")}</p>
      ) : (
        <ul className="grid gap-3 [grid-template-columns:repeat(auto-fill,minmax(240px,1fr))]">
          {data.categories.map((c) => (
            <li key={c.id}>
              <button
                type="button"
                data-testid={`category-${c.id}`}
                onClick={() => openCategory(c.id)}
                className="flex w-full flex-col gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4 text-left hover:bg-[var(--hover)]"
              >
                <span className="flex items-start justify-between gap-2">
                  <span className="font-semibold">{t(`category.${c.id}`, { defaultValue: c.id })}</span>
                  <RiskBadge risk={c.risk} />
                </span>
                <span className="text-xl tabular-nums">{formatBytes(c.reclaimable)}</span>
                <span className="text-xs text-[var(--muted)]">
                  {t("categories.itemCount", { count: c.items })}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
