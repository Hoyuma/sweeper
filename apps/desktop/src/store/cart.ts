// 片付けリスト（通販のカートのようなもの）。どの画面で選んだものもここに入り、削除はここからしか実行できない。
import { create } from "zustand";
import type { CartEntry } from "../lib/api";

export interface CartItem {
  key: string;
  entry: CartEntry;
  /** 表示用 */
  label: string;
  path: string;
  alloc: number;
}

export function cartKey(e: CartEntry): string {
  if (e.kind === "rule") return `rule:${e.ruleId}:${e.path}`;
  if (e.kind === "leftover") return `leftover:${e.path}`;
  if (e.kind === "dev") return `dev:${e.path}`;
  if (e.kind === "duplicate") return `dup:${e.hash}:${e.path}`;
  return `manual:${e.scanId}:${e.nodeId}`;
}

function without(items: Record<string, CartItem>, key: string): Record<string, CartItem> {
  return Object.fromEntries(Object.entries(items).filter(([k]) => k !== key));
}

interface CartStore {
  items: Record<string, CartItem>;
  add: (items: CartItem[]) => void;
  remove: (key: string) => void;
  toggle: (item: CartItem) => void;
  clear: () => void;
}

export const useCart = create<CartStore>((set) => ({
  items: {},
  add: (items) =>
    set((s) => {
      const next = { ...s.items };
      for (const i of items) next[i.key] = i;
      return { items: next };
    }),
  remove: (key) => set((s) => ({ items: without(s.items, key) })),
  toggle: (item) =>
    set((s) =>
      s.items[item.key]
        ? { items: without(s.items, item.key) }
        : { items: { ...s.items, [item.key]: item } },
    ),
  clear: () => set({ items: {} }),
}));
