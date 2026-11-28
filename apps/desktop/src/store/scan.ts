// スキャンの状態（ドライブごと）と、容量の内訳で今見ている場所。
import { create } from "zustand";
import {
  type Progress,
  ROOT_NODE,
  type CachedScan,
  type ScanEvent,
  type Summary,
  cancelScan,
  startScan,
} from "../lib/api";

export interface DriveScan {
  scanId: number;
  root: string;
  running: boolean;
  progress: Progress | null;
  summary: Summary | null;
  unaccounted: number | null;
  error: string | null;
  /** 保存済みの結果から読み込んだもの（fresh=false なら前回の結果のまま） */
  cached?: { savedAt: number; fresh: boolean };
}

export type View =
  | "home"
  | "explore"
  | "categories"
  | "cleanup"
  | "apps"
  | "duplicates"
  | "devcache"
  | "system"
  | "history"
  | "settings";

interface ScanStore {
  view: View;
  scans: Record<string, DriveScan>;
  /** 容量の内訳で見ているドライブとノード */
  activeRoot: string | null;
  nodeId: number;
  /** カテゴリ画面で開いているカテゴリ（null なら一覧） */
  category: string | null;
  /** スキャン開始・完了で増える。クエリのキーに入れて古い応答を捨てる */
  generation: number;
  setView: (v: View) => void;
  start: (root: string) => Promise<void>;
  addCached: (list: CachedScan[]) => void;
  cancel: (root: string) => Promise<void>;
  open: (root: string, nodeId?: number) => void;
  goTo: (nodeId: number) => void;
  openCategory: (id: string | null) => void;
}

export const useScanStore = create<ScanStore>((set, get) => ({
  view: "home",
  scans: {},
  activeRoot: null,
  nodeId: ROOT_NODE,
  category: null,
  generation: 0,
  setView: (view) => set({ view }),

  start: async (root) => {
    const patch = (p: Partial<DriveScan>) =>
      set((s) => {
        const cur = s.scans[root];
        if (!cur) return s;
        return { scans: { ...s.scans, [root]: { ...cur, ...p } } };
      });
    const scanIdRef = { id: -1 };
    const onEvent = (e: ScanEvent) => {
      // 古いスキャンのイベントは捨てる
      if (get().scans[root]?.scanId !== scanIdRef.id) return;
      if (e.kind === "progress") {
        patch({
          progress: {
            files: e.files,
            dirs: e.dirs,
            bytes: e.bytes,
            errors: e.errors,
            elapsedMs: e.elapsedMs,
          },
        });
      } else {
        patch({ running: false, summary: e.summary, unaccounted: e.unaccounted });
        set((s) => ({ generation: s.generation + 1 }));
      }
    };
    set((s) => ({
      scans: {
        ...s.scans,
        [root]: {
          scanId: -1,
          root,
          running: true,
          progress: null,
          summary: null,
          unaccounted: null,
          error: null,
        },
      },
    }));
    try {
      const id = await startScan(root, onEvent);
      scanIdRef.id = id;
      patch({ scanId: id });
      set((s) => ({
        generation: s.generation + 1,
        activeRoot: root,
        nodeId: ROOT_NODE,
        view: "explore",
      }));
    } catch (e) {
      patch({ running: false, error: String(e) });
    }
  },

  addCached: (list) =>
    set((s) => {
      const scans = { ...s.scans };
      for (const c of list) {
        if (scans[c.root]) continue;
        scans[c.root] = {
          scanId: c.scanId,
          root: c.root,
          running: false,
          progress: null,
          summary: { state: "done", method: "mft", totals: c.totals, errors: 0, elapsedMs: 0 },
          unaccounted: c.unaccounted,
          error: null,
          cached: { savedAt: c.savedAt, fresh: c.fresh },
        };
      }
      return { scans, generation: s.generation + 1 };
    }),

  cancel: async (root) => {
    const scan = get().scans[root];
    if (scan && scan.scanId >= 0) await cancelScan(scan.scanId);
  },

  open: (root, nodeId = ROOT_NODE) => set({ activeRoot: root, nodeId, view: "explore" }),
  goTo: (nodeId) => set({ nodeId }),
  openCategory: (category) => set({ category, view: "categories" }),
}));
