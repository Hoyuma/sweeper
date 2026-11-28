import { useTranslation } from "react-i18next";
import type { Risk } from "../../lib/api";

// 色はリスクの意味だけに使い、記号と文字も必ず併記する（PLAN.md「レスポンシブと見た目」）
const ICON: Record<Risk, string> = { safe: "✓", review: "!", system: "⚠" };

export function RiskBadge({ risk }: { risk: Risk }) {
  const { t } = useTranslation();
  return (
    <span
      data-testid={`risk-${risk}`}
      className="inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-xs"
      style={{
        borderColor: `var(--color-risk-${risk})`,
        color: `var(--color-risk-${risk})`,
      }}
    >
      <span aria-hidden="true">{ICON[risk]}</span>
      {t(`risk.${risk}`)}
    </span>
  );
}
