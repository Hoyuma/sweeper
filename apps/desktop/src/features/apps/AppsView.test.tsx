import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import type { AppRow, UninstallEvent } from "../../lib/api";
import { useCart } from "../../store/cart";
import { AppsView } from "./AppsView";

const app = (id: string, name: string, extra: Partial<AppRow> = {}): AppRow => ({
  id,
  name,
  publisher: "Contoso",
  version: "1.0",
  installLocation: null,
  estimatedSize: 1024 ** 2,
  installDate: "20260105",
  kind: "msi",
  silent: true,
  source: "hklm64",
  noRemove: false,
  broken: false,
  lastUsed: null,
  ...extra,
});

beforeEach(() => useCart.setState({ items: {} }));

it("選んだアプリを確認してアンインストールし、残骸（高のみ初期選択）を片付けリストへ入れる", async () => {
  let uninstalled: string[] = [];
  mockIPC((cmd, args) => {
    const a = args as Record<string, unknown>;
    if (cmd === "list_apps")
      return [
        app("a", "Foo Editor"),
        app("b", "Bar Tool", { kind: "other", silent: false }),
        app("c", "Broken App", { broken: true }),
      ];
    if (cmd === "measure_apps") return { a: 5 * 1024 ** 3 };
    if (cmd === "uninstall_apps") {
      uninstalled = a.ids as string[];
      const ch = a.onEvent as { onmessage: (e: UninstallEvent) => void };
      setTimeout(() => {
        ch.onmessage({ kind: "restorePoint", result: { kind: "protectionOff" } });
        ch.onmessage({ kind: "started", id: "a", name: "Foo Editor", silent: true });
        ch.onmessage({ kind: "finished", id: "a", result: { kind: "rebootRequired" } });
        ch.onmessage({ kind: "started", id: "b", name: "Bar Tool", silent: false });
        ch.onmessage({ kind: "finished", id: "b", result: { kind: "failed", code: 1603 } });
        ch.onmessage({
          kind: "done",
          leftovers: [
            { path: "C:\\Users\\a\\AppData\\Roaming\\FooEditor", confidence: "high", app: "Foo Editor", reason: "名前に一致", alloc: 4096, denied: null },
            { path: "C:\\ProgramData\\Contoso", confidence: "medium", app: "Foo Editor", reason: "発行元に一致", alloc: 1024, denied: null },
            { path: "C:\\Program Files\\Foo Editor", confidence: "high", app: "Foo Editor", reason: "残った", alloc: 8192, denied: "保護されています（C:\\Program Files）" },
          ],
        });
      }, 0);
      return null;
    }
  });
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <AppsView />
    </QueryClientProvider>,
  );
  const table = await screen.findByTestId("apps-table");
  // 実測サイズで大きい順。壊れた項目は選べず「一覧から除く」
  await waitFor(() => expect(within(table).getAllByTestId("app-row")[0]).toHaveTextContent("5.0 GB"));
  expect(within(table).getByRole("checkbox", { name: "Broken App を選ぶ" })).toBeDisabled();
  expect(within(table).getByRole("button", { name: "一覧から除く" })).toBeInTheDocument();

  fireEvent.click(within(table).getByRole("checkbox", { name: "Foo Editor を選ぶ" }));
  fireEvent.click(within(table).getByRole("checkbox", { name: "Bar Tool を選ぶ" }));
  fireEvent.click(screen.getByRole("button", { name: "選んだ 2 件をアンインストール" }));
  const dialog = screen.getByRole("dialog");
  expect(dialog).toHaveTextContent("Bar Tool"); // 画面操作が必要なアプリの案内
  fireEvent.click(within(dialog).getByRole("button", { name: "アンインストールする" }));

  // 結果が出るとパネルは作り直されるので、出てから取り直す
  await screen.findByTestId("leftovers");
  const panel = screen.getByTestId("uninstall-run");
  expect(uninstalled).toEqual(["a", "b"]);
  expect(panel).toHaveTextContent("システムの保護がオフ");
  expect(panel).toHaveTextContent("再起動が必要");
  expect(panel).toHaveTextContent("失敗しました（コード 1603）");
  const boxes = within(within(panel).getByTestId("leftovers")).getAllByRole("checkbox");
  expect(boxes.map((b) => (b as HTMLInputElement).checked)).toEqual([true, false, false]);
  expect(boxes[2]).toBeDisabled();
  fireEvent.click(within(panel).getByRole("button", { name: "選んだ残骸を片付けリストへ" }));
  const items = Object.values(useCart.getState().items);
  expect(items).toHaveLength(1);
  expect(items[0]?.entry).toEqual({ kind: "leftover", path: "C:\\Users\\a\\AppData\\Roaming\\FooEditor" });
});
