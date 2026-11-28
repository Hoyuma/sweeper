// 片付けの実行状態（確認 → 実行 → 結果）。
// 画面の中に持つと、別の画面に移ったときに捨てられて「やり直し」に見えるので、アプリ全体で持つ。
// 実行そのものは Rust 側のスレッドで進み、画面を離れても止まらない。
import { create } from "zustand";
import {
  type CartEntry,
  type ItemProgress,
  type PlanView,
  type RunSummary,
  buildPlan,
  executePlan,
} from "../lib/api";
import { useCart } from "./cart";

export type Phase =
  | { kind: "list" }
  | { kind: "planning" }
  | { kind: "review"; plan: PlanView }
  | { kind: "running"; plan: PlanView; done: ItemProgress[] }
  | { kind: "finished"; plan: PlanView; done: ItemProgress[]; summary: RunSummary }
  | { kind: "error"; message: string };

interface CleanupRunStore {
  phase: Phase;
  /** 実行中にウィンドウを閉じようとした（今の項目を終えたら終了する） */
  closing: boolean;
  /** 一覧に戻る。実行中は戻らない（進み具合を見失わないように） */
  back: () => void;
  plan: (entries: CartEntry[]) => Promise<void>;
  /** 実行する。onFinished は完了時に一度だけ呼ぶ（画面が閉じていても呼ぶ） */
  run: (plan: PlanView, onFinished: () => void) => Promise<void>;
  setClosing: () => void;
}

export const useCleanupRun = create<CleanupRunStore>((set, get) => ({
  phase: { kind: "list" },
  closing: false,
  back: () => {
    if (get().phase.kind === "running") return;
    set({ phase: { kind: "list" } });
  },
  plan: async (entries) => {
    set({ phase: { kind: "planning" } });
    try {
      const p = await buildPlan(entries);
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
          useCart.getState().clear();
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
