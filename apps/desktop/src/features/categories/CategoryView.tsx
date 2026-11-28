import { useTranslation } from "react-i18next";
import { type Item, type RuleInfo, denyText } from "../../lib/api";
import { formatBytes, formatCount } from "../../lib/format";
import { type CartItem, cartKey, useCart } from "../../store/cart";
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
  const add = useCart((s) => s.add);
  if (!data) return null;

  const rules = data.rules.filter((r) => r.category === id);
  const groups = new Map<string, RuleInfo[]>();
  for (const r of rules) {
    const key = r.group ?? "";
    groups.set(key, [...(groups.get(key) ?? []), r]);
  }

  const defaults = rules.flatMap((r) =>
    data.items
      .filter((i) => i.ruleId === r.id && i.selectedByDefault && selectable(i))
      .map((i) => toCartItem(r, i)),
  );
  return (
    <div className="max-w-5xl space-y-4">
      <div className="flex gap-2">
        <button type="button" className="btn" onClick={() => openCategory(null)}>
          ← {t("categories.back")}
        </button>
        <button type="button" className="btn" disabled={defaults.length === 0} onClick={() => add(defaults)}>
          {t("categories.addDefaults")}
        </button>
      </div>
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

/** 検出項目を片付けリストの 1 件にする。 */
export function toCartItem(rule: RuleInfo, i: Item): CartItem {
  const entry = { kind: "rule" as const, ruleId: rule.id, path: i.path };
  return { key: cartKey(entry), entry, label: rule.name, path: i.path, alloc: i.alloc };
}

/** 選べる項目か（保護されていない・公式手段ではない）。公式手段はシステム画面から実行する。 */
export function selectable(i: Item): boolean {
  return !i.denied && !i.viaHandler;
}

function RuleCard({ rule, items }: { rule: RuleInfo; items: Item[] }) {
  const { t } = useTranslation();
  const cart = useCart((s) => s.items);
  const toggle = useCart((s) => s.toggle);
  const add = useCart((s) => s.add);
  const remove = useCart((s) => s.remove);
  const total = items.filter((i) => !i.denied).reduce((s, i) => s + i.alloc, 0);
  // ルール単位でまとめて選ぶ（大事な拡張子の項目も含む）。1 件ずつのチェックを続けなくて済むように
  const choosable = items.filter(selectable).map((i) => toCartItem(rule, i));
  const allChosen = choosable.length > 0 && choosable.every((c) => cart[c.key]);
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
        {choosable.length > 1 && (
          <button
            type="button"
            className="btn text-xs"
            title={t("categories.selectRuleHint")}
            onClick={() => (allChosen ? choosable.forEach((c) => remove(c.key)) : add(choosable))}
          >
            {allChosen ? t("categories.unselectRule") : t("categories.selectRule", { count: choosable.length })}
          </button>
        )}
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
              <input
                type="checkbox"
                aria-label={t("categories.select", { path: i.path })}
                disabled={!selectable(i)}
                checked={Boolean(cart[toCartItem(rule, i).key])}
                onChange={() => toggle(toCartItem(rule, i))}
              />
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
