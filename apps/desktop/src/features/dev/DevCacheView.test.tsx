import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import type { DevProjectRow, ToolRow } from "../../lib/api";
import { useCart } from "../../store/cart";
import { DevCacheView } from "./DevCacheView";

const tool = (id: string, installed: boolean, ready = installed): ToolRow => ({
  id,
  name: `${id} のキャッシュ`,
  exe: id,
  args: ["cache", "clean"],
  risk: "safe",
  explain: "ダウンロード済みパッケージの保存",
  installed,
  ready,
  cacheBytes: 2 * 1024 ** 3,
});

const project = (name: string, preselect: boolean, risk: "safe" | "review" = "safe"): DevProjectRow => ({
  path: `C:\\dev\\${name}\\node_modules`,
  projectDir: `C:\\dev\\${name}`,
  projectName: name,
  kind: risk === "safe" ? "nodeModules" : "pythonVenv",
  risk,
  lastModified: Date.UTC(2026, 0, 1),
  alloc: 1024 ** 3,
  explain: "作り直せる",
  preselect,
});

beforeEach(() => useCart.setState({ items: {} }));

it("ツールは確認してから実行し、プロジェクトは初期選択を片付けリストへ", async () => {
  const ran: string[] = [];
  mockIPC((cmd, args) => {
    if (cmd === "list_dev_tools") return [tool("npm", true), tool("yarn", false), tool("docker-images", true, false)];
    if (cmd === "find_dev_projects") return [project("old", true), project("new", false), project("ml", false, "review")];
    if (cmd === "run_dev_tool") {
      ran.push((args as { id: string }).id);
      return { success: true, code: 0, output: "cleaned", timedOut: false };
    }
  });
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <DevCacheView />
    </QueryClientProvider>,
  );
  const npm = await screen.findByTestId("tool-npm");
  expect(within(screen.getByTestId("tool-yarn")).getByRole("button")).toBeDisabled();
  // Docker のエンジンが止まっている：実行できず、理由と確かめ直すボタンを出す
  const docker = screen.getByTestId("tool-docker-images");
  expect(within(docker).getByRole("button", { name: "起動していません" })).toBeDisabled();
  expect(within(docker).getByTestId("tool-not-ready")).toHaveTextContent("Docker Desktop を起動");
  expect(within(docker).getByRole("button", { name: "確かめ直す" })).toBeEnabled();
  fireEvent.click(within(npm).getByRole("button", { name: "実行する" }));
  await waitFor(() => expect(within(npm).getByTestId("tool-output")).toHaveTextContent("cleaned"));
  expect(ran).toEqual(["npm"]);
  expect(confirm).toHaveBeenCalled();

  const table = await screen.findByTestId("dev-projects");
  const boxes = within(table).getAllByRole("checkbox") as HTMLInputElement[];
  expect(boxes.map((b) => b.checked)).toEqual([true, false, false]);
  fireEvent.click(screen.getByRole("button", { name: "選んだ 1 件を片付けリストへ" }));
  expect(Object.values(useCart.getState().items).map((i) => i.entry)).toEqual([
    { kind: "dev", path: "C:\\dev\\old\\node_modules" },
  ]);
  confirm.mockRestore();
});
