import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { DupEvent, DupGroup } from "../../lib/api";
import { useCart } from "../../store/cart";
import { useScanStore } from "../../store/scan";
import { DuplicatesView, type Strategy, autoSelect } from "./DuplicatesView";

const group = (files: [string, number, boolean, boolean][]): DupGroup => ({
  hash: "h1",
  size: 1024 ** 2,
  wasted: 1024 ** 2 * (files.length - 1),
  files: files.map(([path, modified, prot, dl]) => ({ path, modified, protected: prot, inDownloads: dl })),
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
    if (cmd === "find_duplicates") {
      const ch = (args as { onEvent: { onmessage: (e: DupEvent) => void } }).onEvent;
      setTimeout(() => ch.onmessage({ kind: "done", groups: [g] }), 0);
      return null;
    }
  });
  render(<DuplicatesView />);
  fireEvent.click(screen.getByRole("button", { name: "重複を探す" }));
  const list = await screen.findByTestId("dupes-groups");
  expect(screen.getByTestId("dupes-summary")).toHaveTextContent("無駄に使っている容量 2.0 MB");
  const boxes = within(list).getAllByRole("checkbox") as HTMLInputElement[];
  // 既定の軸「保護フォルダ内を残す」
  expect(boxes.map((b) => b.checked)).toEqual([false, true, true]);
  // 残っているのは保護フォルダの 1 つだけなので、それは選べない
  expect(boxes[0]).toBeDisabled();
  // 1 つ外すと、もう 1 つの未選択が増えるので保護フォルダのものも選べるようになる
  fireEvent.click(boxes[1] as HTMLInputElement);
  await waitFor(() => expect(boxes[0]).not.toBeDisabled());
  fireEvent.click(screen.getByRole("button", { name: /片付けリストへ/ }));
  const items = Object.values(useCart.getState().items);
  expect(items.map((i) => i.entry)).toEqual([{ kind: "duplicate", hash: "h1", path: "C:\\Users\\a\\Downloads\\x (1).zip" }]);
});
