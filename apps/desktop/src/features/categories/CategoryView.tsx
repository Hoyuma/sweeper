import { useTranslation } from "react-i18next";
import { type Item, type RuleInfo, denyText } from "../../lib/api";
import { formatBytes, formatCount } from "../../lib/format";
import { useScanStore } from "../../store/scan";
import { CategoryCards } from "./CategoryCards";
import { RiskBadge } from "./RiskBadge";
import { useDetection } from "./useDetection";

/** カテゴリ画面：一覧、または選んだカテゴリの詳細（ルール単位・アプリ別グループ）。 */
export function CategoryView() {
  const category = useScanStore((s) => s.category);
  return category ? <CategoryDetail id={category} /> : <CategoryCards />;
}

function CategoryDetail({ id }: { id: string }) {
  const { t } = useTranslation();
  const { data } = useDetection();
  const openCategory = useScanStore((s) => s.openCategory);
  if (!data) return null;

  const rules = data.rules.filter((r) => r.category === id);
  const groups = new Map<string, RuleInfo[]>();
  for (const r of rules) {
    const key = r.group ?? "";
    groups.set(key, [...(groups.get(key) ?? []), r]);
  }

  return (
    <div className="max-w-5xl space-y-4">
      <button type="button" className="btn" onClick={() => openCategory(null)}>
        ← {t("categories.back")}
      </button>
      <h3 className="text-lg font-semibold">{t(`category.${id}`, { defaultValue: id })}</h3>
      {[...groups.entries()].map(([group, rs]) => (
        <section key={group || "_"} className="space-y-2">
          {group && <h4 className="text-sm font-semibold text-[var(--muted)]">{group}</h4>}
          {rs.map((r) => (
            <RuleCard key={r.id} rule={r} items={data.items.filter((i) => i.ruleId === r.id)} />
          ))}
        </section>
      ))}
    </div>
  );
}

function RuleCard({ rule, items }: { rule: RuleInfo; items: Item[] }) {
  const { t } = useTranslation();
  const total = items.filter((i) => !i.denied).reduce((s, i) => s + i.alloc, 0);
  return (
    <article
      data-testid={`rule-${rule.id}`}
      className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-4"
    >
      <header className="flex flex-wrap items-center gap-2">
        <h5 className="font-semibold">{rule.name}</h5>
        <RiskBadge risk={rule.risk} />
        <span className="text-xs text-[var(--muted)]">{t(`method.${rule.method}`)}</span>
        <span className="ml-auto tabular-nums">{items.length > 0 ? formatBytes(total) : "—"}</span>
      </header>
      {/* 「消すとどうなるか」は必ず出す（CLAUDE.md） */}
      <p className="mt-2 text-sm">{rule.explain}</p>
      {rule.requiresClosed.length > 0 && (
        <p className="mt-1 text-xs text-[var(--muted)]">
          {t("categories.requiresClosed", { apps: rule.requiresClosed.join("、") })}
        </p>
      )}
      {items.length === 0 ? (
        <p className="mt-2 text-xs text-[var(--muted)]">{t("categories.notFound")}</p>
      ) : (
        <ul className="mt-2 space-y-1 text-xs">
          {items.map((i) => (
            <li key={i.path} className="flex items-center gap-2" data-testid="item">
              <span className="min-w-0 flex-1 truncate font-mono" title={i.path}>
                {i.path}
              </span>
              <ItemStatus item={i} />
              <span className="w-20 text-right tabular-nums">
                {i.sizeUnknown ? t("categories.sizeUnknown") : formatBytes(i.alloc)}
              </span>
              <span className="w-16 text-right tabular-nums text-[var(--muted)]">
                {i.sizeUnknown ? "" : formatCount(i.files)}
              </span>
            </li>
          ))}
        </ul>
      )}
    </article>
  );
}

function ItemStatus({ item }: { item: Item }) {
  const { t } = useTranslation();
  const [text, icon] = item.denied
    ? [denyText(item.denied, t), "🔒"]
    : item.viaHandler
      ? [t("categories.viaHandler"), "⚙"]
      : item.needsIndividualCheck
        ? [t("categories.individual"), "☐"]
        : item.selectedByDefault
          ? [t("categories.selectable"), "✓"]
          : [t("categories.optIn"), "○"];
  return (
    <span className="shrink-0 rounded border border-[var(--border)] px-1">
      <span aria-hidden="true">{icon} </span>
      {text}
    </span>
  );
}
