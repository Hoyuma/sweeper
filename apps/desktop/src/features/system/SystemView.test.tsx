import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import type { SystemAction, SystemStatus } from "../../lib/api";
import { SystemView } from "./SystemView";

const status = (over: Partial<SystemStatus> = {}): SystemStatus => ({
  elevated: true,
  managed: false,
  systemOpsAllowed: true,
  hibernate: "full",
  hiberfilBytes: 12 * 1024 ** 3,
  pagefileBytes: 8 * 1024 ** 3,
  searchIndexBytes: 1024 ** 3,
  shadowCopies: [
    { id: "{a}", volume: "V", created: "2026-11-01" },
    { id: "{b}", volume: "V", created: "2026-11-20" },
  ],
  virtualDisks: [{ path: "C:\\wsl\\ext4.vhdx", owner: "wsl:Ubuntu", size: 40 * 1024 ** 3 }],
  handlers: ["Temporary Files"],
  ...over,
});

const wrap = () =>
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <SystemView />
    </QueryClientProvider>,
  );

it("確認してから休止状態を縮小し、元に戻せることを伝える", async () => {
  const sent: SystemAction[] = [];
  mockIPC((cmd, args) => {
    if (cmd === "system_status") return status();
    if (cmd === "detect_categories") return { id: 1, categories: [], rules: [], items: [], warnings: [] };
    if (cmd === "run_system_action") {
      sent.push((args as { action: SystemAction }).action);
      return { restorePoint: { kind: "created", sequence: 1 }, success: true, message: "休止状態の設定を変えました", undoEntry: 5 };
    }
  });
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
  wrap();
  const btn = await screen.findByRole("button", { name: "縮小する（ノート PC におすすめ）" });
  expect(screen.getByText(/現在：通常（12 GB）/)).toBeInTheDocument();
  fireEvent.click(btn); // いいえ
  expect(sent).toHaveLength(0);
  fireEvent.click(btn); // はい
  await waitFor(() => expect(screen.getByTestId("system-result")).toHaveTextContent("履歴から元に戻せます"));
  expect(sent).toEqual([{ kind: "setHibernate", state: "reduced" }]);
  confirm.mockRestore();
});

it("管理下の PC では操作ボタンを無効にして理由を出す", async () => {
  mockIPC((cmd) => {
    if (cmd === "system_status") return status({ managed: true, systemOpsAllowed: false });
    if (cmd === "detect_categories") return { id: 1, categories: [], rules: [], items: [], warnings: [] };
  });
  wrap();
  expect(await screen.findByText(/管理下にあるため/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "圧縮する" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "最新以外を削除する" })).toBeDisabled();
});
