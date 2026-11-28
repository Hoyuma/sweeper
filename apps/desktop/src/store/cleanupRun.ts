// 片付けの実行状態（確認 → 実行 → 結果）。
// 画面の中に持つと、別の画面に移ったときに捨てられて「やり直し」に見えるので、アプリ全体で持つ。
// 実行そのものは Rust 側のスレッドで進み、画面を離れても止まらない。
import { create } from "zustand";
import {
  type ItemProgress,
  type PlanView,
  type RunSummary,
  buildPlan,
  executePlan,
} from "../lib/api";
import { type CartItem, useCart } from "./cart";

export type Phase =
  | { kind: "list" }
  | { kind: "planning" }
  | { kind: "review"; plan: PlanView }
  | { kind: "running"; plan: PlanView; done: ItemProgress[] }
  | { kind: "finished"; plan: PlanView; done: ItemProgress[]; summary: RunSummary }
  | { kind: "error"; message: string };

interface CleanupRunStore {
  phase: Phase;
  /** 確認・実行中の計画に入れた片付けリストの項目（完了時にこれだけを外す） */
  planKeys: string[];
  /** 実行中にウィンドウを閉じようとした（今の項目を終えたら終了する） */
  closing: boolean;
  /** 一覧に戻る。実行中は戻らない（進み具合を見失わないように） */
  back: () => void;
  plan: (items: CartItem[]) => Promise<void>;
  /** 実行する。onFinished は完了時に一度だけ呼ぶ（画面が閉じていても呼ぶ） */
  run: (plan: PlanView, onFinished: () => void) => Promise<void>;
  setClosing: () => void;
}

export const useCleanupRun = create<CleanupRunStore>((set, get) => ({
  phase: { kind: "list" },
  planKeys: [],
  closing: false,
  back: () => {
    if (get().phase.kind === "running") return;
    set({ phase: { kind: "list" } });
  },
  plan: async (items) => {
    const keys = items.map((i) => i.key);
    set({ phase: { kind: "planning" }, planKeys: keys });
    try {
      const p = await buildPlan(items.map((i) => i.entry));
      // 作っている間にリストが変わっていたら、その計画は使わない
      if (get().phase.kind !== "planning" || get().planKeys !== keys) return;
      set({ phase: { kind: "review", plan: p } });
    } catch (e) {
      set({ phase: { kind: "error", message: String(e) } });
    }
  },
  run: async (p, onFinished) => {
    if (get().phase.kind === "running") return;
    const done: ItemProgress[] = [];
    set({ phase: { kind: "running", plan: p, done: [] } });
    try {
      await executePlan(p.id, (e) => {
        if (e.kind === "item") {
          done.push(e);
          set({ phase: { kind: "running", plan: p, done: [...done] } });
        } else if (e.kind === "finished") {
          set({ phase: { kind: "finished", plan: p, done: [...done], summary: e.summary } });
          // 実行中に足された項目は残す
          const { remove } = useCart.getState();
          for (const k of get().planKeys) remove(k);
          onFinished();
        } else {
          set({ phase: { kind: "error", message: e.message } });
        }
      });
    } catch (e) {
      set({ phase: { kind: "error", message: String(e) } });
    }
  },
  setClosing: () => set({ closing: true }),
}));

// 確認中に片付けリストが変わったら（別の画面で選び直したなど）、古い計画は捨てて一覧に戻す。
// 外した項目を消したり、足した項目を飛ばしたりしないため。実行中・結果の表示はそのまま。
useCart.subscribe((s, prev) => {
  if (s.items === prev.items) return;
  const { phase } = useCleanupRun.getState();
  if (phase.kind === "planning" || phase.kind === "review") {
    useCleanupRun.setState({ phase: { kind: "list" }, planKeys: [] });
  }
});
