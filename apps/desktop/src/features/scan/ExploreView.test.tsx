import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import type { ChildRow } from "../../lib/api";
import { useScanStore } from "../../store/scan";
import { ExploreView } from "./ExploreView";

const row = (id: number): ChildRow => ({
  id,
  name: `f${id}`,
  isDir: false,
  size: 1,
  alloc: 1,
  cloud: 0,
  files: 1,
  dirs: 0,
  modified: null,
  link: false,
  placeholder: false,
  unreadable: false,
  hardlink: false,
  skipped: false,
});

beforeEach(() => {
  useScanStore.setState({
    activeRoot: "C:\\",
    nodeId: 0,
    scans: {
      "C:\\": {
        scanId: 1,
        root: "C:\\",
        running: false,
        progress: null,
        summary: null,
        unaccounted: null,
        error: null,
      },
    },
  });
});

it("「さらに表示」は次のオフセットを取りに行く（上限で止まらない）", async () => {
  const offsets: number[] = [];
  mockIPC((cmd, args) => {
    const a = args as { offset: number; limit: number };
    if (cmd === "get_node")
      return { row: { ...row(0), isDir: true }, path: "C:\\", breadcrumbs: [{ id: 0, name: "C:\\" }] };
    if (cmd === "list_children") {
      offsets.push(a.offset);
      const total = 1001;
      const items = Array.from(
        { length: Math.min(a.limit, total - a.offset) },
        (_, i) => row(a.offset + i + 1),
      );
      return { items, total, offset: a.offset };
    }
    if (cmd === "extension_summary") return [];
  });
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <ExploreView />
    </QueryClientProvider>,
  );
  const more = await screen.findByRole("button", { name: /さらに表示（残り 1 件）/ });
  fireEvent.click(more);
  await waitFor(() => expect(offsets).toContain(1000));
  await waitFor(() => expect(screen.queryByRole("button", { name: /さらに表示/ })).not.toBeInTheDocument());
});
