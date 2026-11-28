import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CartEntry, PlanView, QuarantineRow, RunEvent } from "../../lib/api";
import { useCart } from "../../store/cart";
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
