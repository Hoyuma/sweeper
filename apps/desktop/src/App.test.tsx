import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { App } from "./App";
import type { AppInfo, ChildRow, Detection, ScanEvent, Settings, VolumeInfo } from "./lib/api";
import { useCart } from "./store/cart";
import { useScanStore } from "./store/scan";

const initial = useScanStore.getState();

const info = (mode: AppInfo["mode"]): AppInfo => ({
  version: "0.1.0",
  mode,
  dataDir: "C:\\ProgramData\\Sweeper",
  logDir: "C:\\ProgramData\\Sweeper\\logs",
  user: { name: "PC\\u", processName: "PC\\u", otherAccount: false },
});

const volume: VolumeInfo = {
  root: "C:\\",
  label: "Windows",
  fileSystem: "NTFS",
  kind: "fixed",
  total: 500 * 1024 ** 3,
  free: 100 * 1024 ** 3,
  isSystem: true,
  serial: 1,
};

const row = (id: number, name: string, alloc: number, isDir = true): ChildRow => ({
  id,
  name,
  isDir,
  size: alloc,
  alloc,
  cloud: 0,
  files: isDir ? 10 : 1,
  dirs: 0,
  modified: Date.UTC(2026, 0, 2),
  link: false,
  placeholder: false,
  unreadable: false,
  hardlink: false,
  skipped: false,
});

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

const detection: Detection = {
  id: 1,
  categories: [
    { id: "browser-cache", risk: "safe", reclaimable: 3 * 1024 ** 3, items: 2, rules: 1 },
    { id: "windows-update", risk: "system", reclaimable: 1024 ** 3, items: 1, rules: 1 },
  ],
  rules: [
    {
      id: "browser.chrome.cache",
      category: "browser-cache",
      name: "Google Chrome のキャッシュ",
      group: "Google Chrome",
      risk: "safe",
      explain: "次回起動時に自動で作り直される",
      requiresClosed: ["chrome.exe"],
      method: "deleteContents",
      handler: null,
      rebootOk: false,
    },
  ],
  items: [
    {
      ruleId: "browser.chrome.cache",
      path: "C:\\Users\\a\\AppData\\Local\\Google\\Chrome\\User Data\\Default\\Cache",
      isDir: true,
      size: 3 * 1024 ** 3,
      alloc: 3 * 1024 ** 3,
      files: 100,
      viaHandler: false,
      denied: null,
      needsIndividualCheck: false,
      selectedByDefault: true,
      sizeUnknown: false,
    },
    {
      ruleId: "browser.chrome.cache",
      path: "D:\\Work\\Chrome\\Cache",
      isDir: true,
      size: 10,
      alloc: 10,
      files: 1,
      viaHandler: false,
      denied: { type: "protected", kind: "userFolder", matched: "D:\\Work" },
      needsIndividualCheck: false,
      selectedByDefault: false,
      sizeUnknown: false,
    },
  ],
  warnings: [],
};

/** どのテストでも共通の command */
function base(cmd: string): unknown {
  if (cmd === "get_settings") return settings;
  if (cmd === "detect_categories") return detection;
  if (cmd === "get_protections")
    return [{ path: "C:\\Users\\a\\Documents", kind: "knownFolder", source: "既知フォルダ:Documents" }];
  if (cmd === "load_cached_scans") return [];
  return undefined;
}

beforeEach(() => {
  useScanStore.setState(initial, true);
});

describe("App", () => {
  it("別アカウントで昇格しているときは対象ユーザーを表示する", async () => {
    mockIPC((cmd) => {
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info")
        return {
          ...info("elevated"),
          user: { name: "CORP\\j1", processName: "PC\\admin", otherAccount: true },
        };
      if (cmd === "get_volumes") return [];
    });
    render(<App />);
    const note = await screen.findByTestId("other-account");
    expect(note).toHaveTextContent("CORP\\j1");
    expect(note).toHaveTextContent("PC\\admin として管理者に昇格中");
  });

  it("同じアカウントなら対象ユーザーの表示は出さない", async () => {
    mockIPC((cmd) => {
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info") return info("elevated");
      if (cmd === "get_volumes") return [];
    });
    render(<App />);
    await screen.findByTestId("mode-badge");
    expect(screen.queryByTestId("other-account")).not.toBeInTheDocument();
  });

  it("管理者モードとドライブ一覧を表示する", async () => {
    mockIPC((cmd) => {
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info") return info("elevated");
      if (cmd === "get_volumes") return [volume];
      if (cmd === "load_cached_scans") return [];
    });
    render(<App />);
    expect(await screen.findByTestId("mode-badge")).toHaveTextContent("管理者として実行中");
    expect(screen.getByText("C:\\ProgramData\\Sweeper")).toBeInTheDocument();
    const card = await screen.findByTestId("drive-C");
    expect(card).toHaveTextContent("Windows (C:)");
    expect(card).toHaveTextContent("400 GB 使用 / 500 GB");
    expect(within(card).getByRole("meter")).toHaveAttribute("aria-valuenow", "80");
    expect(screen.queryByText(/縮退モード/)).not.toBeInTheDocument();
  });

  it("縮退モードでは説明を出す", async () => {
    mockIPC((cmd) => {
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info") return info("limited");
      if (cmd === "get_volumes") return [];
    });
    render(<App />);
    expect(await screen.findByTestId("mode-badge")).toHaveTextContent("縮退モード");
    expect(screen.getByText(/管理者として起動してください/)).toBeInTheDocument();
  });

  it("取得に失敗したらエラーを出す", async () => {
    mockIPC(() => {
      throw new Error("boom");
    });
    render(<App />);
    const alerts = await screen.findAllByRole("alert");
    expect(alerts.some((a) => a.textContent?.includes("boom"))).toBe(true);
  });

  it("スキャンして内訳を掘れる", async () => {
    let emit: (e: ScanEvent) => void = () => {
      throw new Error("start_scan がまだ呼ばれていない");
    };
    const calls: string[] = [];
    mockIPC((cmd, args) => {
      calls.push(cmd);
      if (base(cmd) !== undefined) return base(cmd);
      const a = args as Record<string, unknown>;
      switch (cmd) {
        case "get_app_info":
          return info("elevated");
        case "get_volumes":
          return [volume];
        case "start_scan": {
          const ch = a.onEvent as { onmessage: (e: ScanEvent) => void };
          emit = (e) => ch.onmessage(e);
          return 7;
        }
        case "get_node":
          return a.nodeId === 0
            ? { row: row(0, "", 3000), path: "C:\\", breadcrumbs: [{ id: 0, name: "C:\\" }] }
            : {
                row: row(1, "Users", 2000),
                path: "C:\\Users",
                breadcrumbs: [
                  { id: 0, name: "C:\\" },
                  { id: 1, name: "Users" },
                ],
              };
        case "list_children":
          return a.nodeId === 0
            ? { items: [row(1, "Users", 2000), row(2, "pagefile.sys", 1000, false)], total: 2, offset: 0 }
            : { items: [row(3, "me", 2000)], total: 1, offset: 0 };
        case "extension_summary":
          return [{ ext: "sys", files: 1, size: 1000, alloc: 1000 }];
        case "load_cached_scans":
          return [];
        case "open_in_explorer":
          return null;
      }
    });
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "スキャン" }));

    // スキャン開始で内訳画面へ移り、ルートの子が並ぶ
    expect(await screen.findByText("Users")).toBeInTheDocument();
    expect(screen.getByText("pagefile.sys")).toBeInTheDocument();
    expect(useScanStore.getState().scans["C:\\"]?.scanId).toBe(7);

    // 進捗と完了イベント
    emit({ kind: "progress", files: 5, dirs: 1, bytes: 2048, errors: 0, elapsedMs: 100 });
    await waitFor(() =>
      expect(useScanStore.getState().scans["C:\\"]?.progress?.files).toBe(5),
    );
    emit({
      kind: "finished",
      summary: {
        state: "done",
        totals: { size: 3000, alloc: 3000, cloud: 0, files: 11, dirs: 1 },
        errors: 0,
        elapsedMs: 1200,
        method: "mft",
      },
      unaccounted: 4096,
    });
    await waitFor(() => expect(useScanStore.getState().scans["C:\\"]?.running).toBe(false));
    expect(await screen.findByText(".sys")).toBeInTheDocument();

    // ダブルクリックで掘る → パンくずが伸びる
    fireEvent.doubleClick(screen.getByText("Users"));
    expect(await screen.findByText("me")).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "breadcrumb" })).toHaveTextContent("Users");

    // Backspace で戻る
    fireEvent.keyDown(screen.getByTestId("tree-table"), { key: "Backspace" });
    expect(await screen.findByText("pagefile.sys")).toBeInTheDocument();

    // エクスプローラーで開く
    const [reveal] = screen.getAllByRole("button", { name: "エクスプローラーで開く" });
    if (!reveal) throw new Error("ボタンがある");
    fireEvent.click(reveal);
    await waitFor(() => expect(calls).toContain("open_in_explorer"));

    // ホームに戻ると完了の要約と未計上が出る
    fireEvent.click(screen.getByRole("button", { name: /ホーム/ }));
    const card = await screen.findByTestId("drive-C");
    expect(card).toHaveTextContent("11 件");
    expect(card).toHaveTextContent("未計上");
  });

  it("カテゴリカードから詳細を開ける（説明・終了が必要なアプリ・保護理由）", async () => {
    mockIPC((cmd) => {
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info") return info("elevated");
      if (cmd === "get_volumes") return [];
    });
    render(<App />);
    expect(await screen.findByTestId("reclaimable-total")).toHaveTextContent("4.0 GB");
    const card = screen.getByTestId("category-browser-cache");
    expect(card).toHaveTextContent("ブラウザのキャッシュ");
    expect(within(card).getByTestId("risk-safe")).toHaveTextContent("安全");
    fireEvent.click(card);
    const rule = await screen.findByTestId("rule-browser.chrome.cache");
    expect(rule).toHaveTextContent("次回起動時に自動で作り直される");
    expect(rule).toHaveTextContent("chrome.exe");
    const items = within(rule).getAllByTestId("item");
    expect(items[0]).toHaveTextContent("既定で選択");
    expect(items[1]).toHaveTextContent("保護：業務フォルダ");
  });

  it("ルール単位でまとめて選べる（1 件ずつ確認の項目も含む）・まとめて外せる", async () => {
    const thumb = (n: number) => ({
      ruleId: "shell.thumbcache",
      path: `C:\\Users\\a\\AppData\\Local\\Microsoft\\Windows\\Explorer\\thumbcache_${n}.db`,
      isDir: false,
      size: 1024,
      alloc: 1024,
      files: 1,
      viaHandler: false,
      denied: null,
      needsIndividualCheck: true,
      selectedByDefault: false,
      sizeUnknown: false,
    });
    const d: Detection = {
      ...detection,
      categories: [{ id: "thumbnails", risk: "safe", reclaimable: 2048, items: 2, rules: 1 }],
      rules: [
        {
          id: "shell.thumbcache",
          category: "thumbnails",
          name: "サムネイルのキャッシュ",
          group: null,
          risk: "safe",
          explain: "作り直される",
          requiresClosed: [],
          method: "deleteDir",
          handler: null,
          rebootOk: true,
        },
      ],
      items: [thumb(16), thumb(32)],
    };
    mockIPC((cmd) => {
      if (cmd === "detect_categories") return d;
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info") return info("elevated");
      if (cmd === "get_volumes") return [];
    });
    useCart.setState({ items: {} });
    render(<App />);
    fireEvent.click(await screen.findByTestId("category-thumbnails"));
    const rule = await screen.findByTestId("rule-shell.thumbcache");
    fireEvent.click(within(rule).getByRole("button", { name: "まとめて選ぶ（2 件）" }));
    expect(Object.keys(useCart.getState().items)).toHaveLength(2);
    for (const box of within(rule).getAllByRole("checkbox")) expect(box).toBeChecked();
    fireEvent.click(within(rule).getByRole("button", { name: "まとめて外す" }));
    expect(Object.keys(useCart.getState().items)).toHaveLength(0);
  });

  it("初回はウィザードを出し、業務フォルダを登録して完了できる", async () => {
    let saved: Settings | null = null;
    mockIPC((cmd, args) => {
      if (cmd === "get_settings") return saved ?? { ...settings, wizardDone: false };
      if (cmd === "save_settings") {
        saved = (args as { settings: Settings }).settings;
        return saved;
      }
      if (base(cmd) !== undefined) return base(cmd);
      if (cmd === "get_app_info") return info("elevated");
      if (cmd === "get_volumes") return [];
    });
    render(<App />);
    const dialog = await screen.findByRole("dialog");
    expect(await within(dialog).findByTestId("wizard-detected")).toHaveTextContent("Documents");
    fireEvent.click(within(dialog).getByRole("button", { name: "次へ" }));
    const input = within(dialog).getByRole("textbox");
    fireEvent.change(input, { target: { value: "relative" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "追加" }));
    expect(within(dialog).getByRole("alert")).toBeInTheDocument();
    fireEvent.change(input, { target: { value: "D:\\Work" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "追加" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "完了" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(saved).toMatchObject({ wizardDone: true, workFolders: ["D:\\Work"] });
  });
});
