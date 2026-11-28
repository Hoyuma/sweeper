import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CartEntry, PlanView, QuarantineRow, RunEvent } from "../../lib/api";
import { useCart } from "../../store/cart";
import { useCleanupRun } from "../../store/cleanupRun";
import { QuarantineList } from "../history/HistoryView";
import { CleanupView } from "./CleanupView";

const wrap = (ui: ReactNode) =>
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      {ui}
    </QueryClientProvider>,
  );

const plan: PlanView = {
  id: 3,
  items: [
    { path: "C:\\Users\\a\\AppData\\Local\\Temp", action: "deleteContents", alloc: 2048, source: "temp.user", requiresClosed: [] },
    { path: "C:\\Users\\a\\Downloads\\old.zip", action: "quarantine", alloc: 4096, source: "downloads.old", requiresClosed: [] },
  ],
  rejected: [{ path: "C:\\Users\\a\\Documents\\x", reason: "保護されています（Documents）" }],
  deleteBytes: 2048,
  quarantineBytes: 4096,
  runningApps: ["chrome.exe"],
};

beforeEach(() => {
  useCart.setState({ items: {} });
  useCleanupRun.setState({ phase: { kind: "list" }, planKeys: [], closing: false });
});

describe("片付けリスト", () => {
  it("確認 → 実行 → 結果を表示し、リストを空にする", async () => {
    const entry: CartEntry = { kind: "rule", ruleId: "temp.user", path: plan.items[0]?.path ?? "" };
    useCart.getState().add([{ key: "k1", entry, label: "ユーザーの一時ファイル", path: entry.path, alloc: 2048 }]);
    let sent: CartEntry[] = [];
    mockIPC((cmd, args) => {
      if (cmd === "build_plan") {
        sent = (args as { entries: CartEntry[] }).entries;
        return plan;
      }
      if (cmd === "execute_plan") {
        const ch = (args as { onEvent: { onmessage: (e: RunEvent) => void } }).onEvent;
        setTimeout(() => {
          ch.onmessage({
            kind: "item",
            index: 0,
            total: 2,
            path: plan.items[0]?.path ?? "",
            outcome: { kind: "done", freed: 2048, report: { files: 3, dirs: 0, skipped: 1 } },
          });
          ch.onmessage({
            kind: "item",
            index: 1,
            total: 2,
            path: plan.items[1]?.path ?? "",
            outcome: { kind: "skipped", reason: { type: "changed", what: "modified" } },
          });
          ch.onmessage({
            kind: "finished",
            summary: { operationId: "op", done: 1, quarantined: 0, scheduled: 0, skipped: 1, failed: 0, freed: 2048, quarantinedBytes: 0 },
          });
        }, 0);
        return null;
      }
    });
    wrap(<CleanupView />);
    expect(screen.getByTestId("cart")).toHaveTextContent("ユーザーの一時ファイル");
    fireEvent.click(screen.getByRole("button", { name: "確認する" }));
    const review = await screen.findByTestId("plan-review");
    expect(sent).toEqual([entry]);
    expect(within(review).getByRole("alert")).toHaveTextContent("chrome.exe");
    expect(within(review).getByTestId("plan-rejected")).toHaveTextContent("Documents");
    fireEvent.click(within(review).getByRole("button", { name: "実行する" }));
    const summary = await screen.findByTestId("run-summary");
    expect(summary).toHaveTextContent("空いた容量 2.0 KB");
    const results = screen.getByTestId("run-results");
    expect(results).toHaveTextContent("1 件は使用中などで残した");
    expect(results).toHaveTextContent("スキャン後に変わったため飛ばした");
    await waitFor(() => expect(Object.keys(useCart.getState().items)).toHaveLength(0));
  });
});

describe("片付けリスト（画面の移動）", () => {
  it("実行中に別の画面へ移って戻っても、進み具合と結果が残る", async () => {
    const entry: CartEntry = { kind: "rule", ruleId: "temp.user", path: plan.items[0]?.path ?? "" };
    useCart.getState().add([{ key: "k1", entry, label: "ユーザーの一時ファイル", path: entry.path, alloc: 2048 }]);
    let ch: { onmessage: (e: RunEvent) => void } | undefined;
    let executes = 0;
    mockIPC((cmd, args) => {
      if (cmd === "build_plan") return plan;
      if (cmd === "execute_plan") {
        executes += 1;
        ch = (args as { onEvent: { onmessage: (e: RunEvent) => void } }).onEvent;
        return null;
      }
      if (cmd === "cleanup_running") return false;
    });
    const first = wrap(<CleanupView />);
    fireEvent.click(screen.getByRole("button", { name: "確認する" }));
    fireEvent.click(within(await screen.findByTestId("plan-review")).getByRole("button", { name: "実行する" }));
    await waitFor(() => expect(ch).toBeDefined());
    ch?.onmessage({
      kind: "item",
      index: 0,
      total: 2,
      path: plan.items[0]?.path ?? "",
      outcome: { kind: "done", freed: 2048, report: { files: 3, dirs: 0, skipped: 0 } },
    });
    // 別の画面へ（片付けリストの画面は捨てられる）
    first.unmount();
    // 離れている間に 1 件進む
    ch?.onmessage({
      kind: "item",
      index: 1,
      total: 2,
      path: plan.items[1]?.path ?? "",
      outcome: { kind: "quarantined", bytes: 4096 },
    });
    // 戻ると、やり直しではなく実行中の表示のまま
    const second = wrap(<CleanupView />);
    expect(await screen.findByText("実行中… 2 / 2")).toBeInTheDocument();
    expect(screen.queryByTestId("cart")).toBeNull();
    expect(screen.getByRole("button", { name: "中止" })).toBeInTheDocument();
    second.unmount();
    // 離れている間に終わっても、結果が見られ、リストは空になる
    ch?.onmessage({
      kind: "finished",
      summary: { operationId: "op", done: 1, quarantined: 1, scheduled: 0, skipped: 0, failed: 0, freed: 2048, quarantinedBytes: 4096 },
    });
    expect(Object.keys(useCart.getState().items)).toHaveLength(0);
    wrap(<CleanupView />);
    expect(screen.getByTestId("run-summary")).toHaveTextContent("空いた容量 2.0 KB");
    expect(executes).toBe(1);
  });

  it("確認中に別の画面でリストを変えたら、古い計画では実行させない", async () => {
    const entry: CartEntry = { kind: "rule", ruleId: "temp.user", path: plan.items[0]?.path ?? "" };
    useCart.getState().add([{ key: "k1", entry, label: "ユーザーの一時ファイル", path: entry.path, alloc: 2048 }]);
    const calls: string[] = [];
    mockIPC((cmd) => {
      calls.push(cmd);
      if (cmd === "build_plan") return plan;
      if (cmd === "cleanup_running") return false;
    });
    const first = wrap(<CleanupView />);
    fireEvent.click(screen.getByRole("button", { name: "確認する" }));
    await screen.findByTestId("plan-review");
    first.unmount();
    // カテゴリの画面で外した
    useCart.getState().remove("k1");
    wrap(<CleanupView />);
    expect(screen.queryByTestId("plan-review")).toBeNull();
    expect(screen.getByText("片付けリストは空です。カテゴリや容量の内訳から追加してください。")).toBeInTheDocument();
    expect(calls).not.toContain("execute_plan");
  });

  it("実行中に足した項目は、完了しても片付けリストに残る", async () => {
    const entry: CartEntry = { kind: "rule", ruleId: "temp.user", path: plan.items[0]?.path ?? "" };
    useCart.getState().add([{ key: "k1", entry, label: "ユーザーの一時ファイル", path: entry.path, alloc: 2048 }]);
    let ch: { onmessage: (e: RunEvent) => void } | undefined;
    mockIPC((cmd, args) => {
      if (cmd === "build_plan") return plan;
      if (cmd === "execute_plan") {
        ch = (args as { onEvent: { onmessage: (e: RunEvent) => void } }).onEvent;
        return null;
      }
      if (cmd === "cleanup_running") return false;
    });
    wrap(<CleanupView />);
    fireEvent.click(screen.getByRole("button", { name: "確認する" }));
    fireEvent.click(within(await screen.findByTestId("plan-review")).getByRole("button", { name: "実行する" }));
    await waitFor(() => expect(ch).toBeDefined());
    const later: CartEntry = { kind: "dev", path: "C:\\src\\app\\node_modules" };
    useCart.getState().add([{ key: "k2", entry: later, label: "node_modules", path: later.path, alloc: 1024 }]);
    // 実行中の表示は変わらない
    expect(screen.getByText("実行中… 0 / 2")).toBeInTheDocument();
    ch?.onmessage({
      kind: "finished",
      summary: { operationId: "op", done: 1, quarantined: 0, scheduled: 0, skipped: 0, failed: 0, freed: 2048, quarantinedBytes: 0 },
    });
    await waitFor(() => expect(Object.keys(useCart.getState().items)).toEqual(["k2"]));
  });

  it("状態を失っても、裏で実行中なら新しく実行させない", async () => {
    const entry: CartEntry = { kind: "rule", ruleId: "temp.user", path: plan.items[0]?.path ?? "" };
    useCart.getState().add([{ key: "k1", entry, label: "ユーザーの一時ファイル", path: entry.path, alloc: 2048 }]);
    const calls: string[] = [];
    mockIPC((cmd) => {
      calls.push(cmd);
      if (cmd === "cleanup_running") return true;
    });
    wrap(<CleanupView />);
    expect(await screen.findByRole("status")).toHaveTextContent("片付けを実行中です");
    expect(screen.getByRole("button", { name: "確認する" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "中止" }));
    await waitFor(() => expect(calls).toContain("cancel_cleanup"));
  });
});

describe("隔離の一覧", () => {
  it("合計と残り日数を出し、元に戻す・完全削除（確認つき）を呼ぶ", async () => {
    const rows: QuarantineRow[] = [
      { entryId: 7, original: "C:\\Users\\a\\Downloads\\old.zip", isDir: false, alloc: 1024 ** 2, quarantinedAt: 0, daysLeft: 5 },
    ];
    const calls: [string, unknown][] = [];
    mockIPC((cmd, args) => {
      calls.push([cmd, args]);
      if (cmd === "list_quarantine") return rows;
      if (cmd === "restore_quarantined") return null;
      if (cmd === "purge_quarantined") return 1024 ** 2;
    });
    const confirm = vi.spyOn(window, "confirm");
    wrap(<QuarantineList />);
    await waitFor(() =>
      expect(screen.getByTestId("quarantine-total")).toHaveTextContent("隔離中 1.0 MB（1 件）"),
    );
    const list = screen.getByTestId("quarantine-list");
    expect(list).toHaveTextContent("あと 5 日");
    fireEvent.click(within(list).getByRole("button", { name: "元に戻す" }));
    await waitFor(() => expect(calls.some(([c, a]) => c === "restore_quarantined" && (a as { entryId: number }).entryId === 7)).toBe(true));
    // 確認で「いいえ」なら呼ばない
    confirm.mockReturnValueOnce(false);
    fireEvent.click(within(list).getByRole("button", { name: "完全削除" }));
    expect(calls.some(([c]) => c === "purge_quarantined")).toBe(false);
    confirm.mockReturnValueOnce(true);
    fireEvent.click(within(list).getByRole("button", { name: "完全削除" }));
    await waitFor(() => expect(calls.some(([c]) => c === "purge_quarantined")).toBe(true));
    confirm.mockRestore();
  });
});
