import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { DupEvent, DupGroup } from "../../lib/api";
import { useCart } from "../../store/cart";
import { useScanStore } from "../../store/scan";
import type { Settings } from "../../lib/api";
import { DuplicatesView, type Strategy, autoSelect, isUnder, parentFolder, selectAllowedIn } from "./DuplicatesView";

const settings: Settings = {
  wizardDone: true,
  workFolders: [],
  unprotected: [],
  dupAllowedFolders: [],
  quarantineDays: 7,
  includeOtherUsers: false,
  quarantineSafeItems: false,
  allowSystemOnManaged: false,
};

const group = (files: [string, number, boolean, boolean][]): DupGroup => ({
  hash: "h1",
  size: 1024 ** 2,
  wasted: 1024 ** 2 * (files.length - 1),
  files: files.map(([path, modified, prot, dl]) => ({ path, modified, protected: prot, allowed: false, inDownloads: dl })),
});

describe("autoSelect（Rust と同じ規則）", () => {
  it("どの軸でもグループ全部は選ばず、保護フォルダ内は選ばない", () => {
    const strategies: Strategy[] = ["keepProtected", "keepOldest", "deleteDownloads"];
    for (let n = 2; n <= 4; n++) {
      for (let mask = 0; mask < 1 << (2 * n); mask++) {
        const g = group(
          Array.from({ length: n }, (_, i) => [`f${i}`, (i * 7) % 3, ((mask >> (2 * i)) & 1) === 1, ((mask >> (2 * i + 1)) & 1) === 1]),
        );
        for (const s of strategies) {
          const sel = autoSelect(g, s);
          expect(sel.some((x) => !x)).toBe(true);
          g.files.forEach((f, i) => expect(f.protected && sel[i]).toBe(false));
        }
      }
    }
  });
});

beforeEach(() => {
  useCart.setState({ items: {} });
  useScanStore.setState({
    scans: {
      "C:\\": { scanId: 4, root: "C:\\", running: false, progress: null, summary: null, unaccounted: null, error: null },
    },
  });
});

it("探して、最後の 1 つは外せず、選んだものを隔離として片付けリストへ入れる", async () => {
  const g = group([
    ["C:\\Users\\a\\Documents\\x.zip", 1, true, false],
    ["C:\\Users\\a\\Downloads\\x.zip", 2, false, true],
    ["C:\\Users\\a\\Downloads\\x (1).zip", 3, false, true],
  ]);
  mockIPC((cmd, args) => {
    if (cmd === "get_settings") return settings;
    if (cmd === "find_duplicates") {
      const ch = (args as { onEvent: { onmessage: (e: DupEvent) => void } }).onEvent;
      setTimeout(() => ch.onmessage({ kind: "done", groups: [g] }), 0);
      return null;
    }
  });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <DuplicatesView />
    </QueryClientProvider>,
  );
  fireEvent.click(screen.getByRole("button", { name: "重複を探す" }));
  const list = await screen.findByTestId("dupes-groups");
  expect(screen.getByTestId("dupes-summary")).toHaveTextContent("無駄に使っている容量 2.0 MB");
  const boxes = within(list).getAllByRole("checkbox") as HTMLInputElement[];
  // 既定の軸「保護フォルダ内を残す」
  expect(boxes.map((b) => b.checked)).toEqual([false, true, true]);
  // 保護フォルダ内のものは、フォルダを許可するまで選べない
  expect(boxes[0]).toBeDisabled();
  fireEvent.click(boxes[1] as HTMLInputElement);
  await waitFor(() => expect(boxes[1]).not.toBeChecked());
  expect(boxes[0]).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name: /片付けリストへ/ }));
  const items = Object.values(useCart.getState().items);
  expect(items.map((i) => i.entry)).toEqual([{ kind: "duplicate", hash: "h1", path: "C:\\Users\\a\\Downloads\\x (1).zip" }]);
});

describe("フォルダ単位の許可", () => {
  it("parentFolder と isUnder は要素単位・大小文字無視", () => {
    expect(parentFolder("C:\\Users\\a\\Pictures\\x.jpg")).toBe("C:\\Users\\a\\Pictures");
    expect(parentFolder("C:\\x.jpg")).toBeNull();
    expect(isUnder("C:\\Users\\A\\Pictures\\x.jpg", "c:\\users\\a\\pictures")).toBe(true);
    expect(isUnder("C:\\Users\\a\\Pictures2\\x.jpg", "C:\\Users\\a\\Pictures")).toBe(false);
  });

  it("許可済みになったものだけを選び、Git などで保護のままのものは選ばず、全部が対象でも 1 つは残る", () => {
    const pics = "C:\\Users\\a\\Pictures";
    const allow = (g: DupGroup, allowed: boolean[]): DupGroup => ({
      ...g,
      files: g.files.map((f, i) => (allowed[i] ? { ...f, protected: false, allowed: true } : f)),
    });
    const mixed = allow(
      { ...group([[`${pics}\\x.jpg`, 1, true, false], ["C:\\Users\\a\\Desktop\\x.jpg", 2, true, false]]), hash: "m" },
      [true, false],
    );
    // repo の中は Rust 側の判定で許可済みにならなかった
    const repo = allow(
      { ...group([[`${pics}\\z.jpg`, 1, true, false], [`${pics}\\repo\\z.jpg`, 2, true, false]]), hash: "r" },
      [true, false],
    );
    const inside = allow(
      { ...group([[`${pics}\\y.jpg`, 5, true, false], [`${pics}\\old\\y.jpg`, 1, true, false]]), hash: "i" },
      [true, true],
    );
    const sel = selectAllowedIn([mixed, repo, inside], { m: [false, false], r: [false, false], i: [false, false] }, pics);
    expect(sel.m).toEqual([true, false]);
    expect(sel.r).toEqual([true, false]);
    // 両方とも許可フォルダ内：いちばん古い old のものを残す
    expect(sel.i).toEqual([true, false]);
  });

  it("画面から「このフォルダの重複を許可」すると設定に保存し、選べるようになる", async () => {
    const g = group([
      ["C:\\Users\\a\\Pictures\\x.jpg", 1, true, false],
      ["C:\\Users\\a\\Pictures\\copy\\x.jpg", 2, true, false],
      ["C:\\Users\\a\\Desktop\\x.jpg", 3, true, false],
    ]);
    let allowedArg: string | null = null;
    mockIPC((cmd, args) => {
      if (cmd === "get_settings") return settings;
      if (cmd === "allow_dup_folder") {
        allowedArg = (args as { folder: string }).folder;
        const folder = allowedArg;
        return {
          settings: { ...settings, dupAllowedFolders: [folder] },
          groups: [
            {
              ...g,
              files: g.files.map((f) =>
                isUnder(f.path, folder) ? { ...f, protected: false, allowed: true } : f,
              ),
            },
          ],
        };
      }
      if (cmd === "find_duplicates") {
        const ch = (args as { onEvent: { onmessage: (e: DupEvent) => void } }).onEvent;
        setTimeout(() => ch.onmessage({ kind: "done", groups: [g] }), 0);
        return null;
      }
    });
    window.confirm = () => true;
    render(
      <QueryClientProvider client={new QueryClient()}>
        <DuplicatesView />
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "重複を探す" }));
    const list = await screen.findByTestId("dupes-groups");
    const boxes = within(list).getAllByRole("checkbox") as HTMLInputElement[];
    expect(boxes.every((b) => b.disabled && !b.checked)).toBe(true);
    fireEvent.click(within(list).getAllByRole("button", { name: "このフォルダの重複を許可" })[1] as HTMLElement);
    await waitFor(() => expect(allowedArg).toBe("C:\\Users\\a\\Pictures\\copy"));
    await waitFor(() => expect(boxes[1]).toBeChecked());
    expect(boxes[0]).not.toBeChecked();
    expect(boxes[2]).toBeDisabled();
    expect(within(list).getByText(/重複の削除を許可済み/)).toBeInTheDocument();
  });
});
