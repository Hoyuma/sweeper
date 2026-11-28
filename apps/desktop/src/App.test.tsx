import { mockIPC } from "@tauri-apps/api/mocks";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "./App";
import type { AppInfo } from "./lib/api";

const info = (mode: AppInfo["mode"]): AppInfo => ({
  version: "0.1.0",
  mode,
  dataDir: "C:\\ProgramData\\Sweeper",
  logDir: "C:\\ProgramData\\Sweeper\\logs",
});

describe("App", () => {
  it("管理者モードを表示する", async () => {
    mockIPC((cmd) => (cmd === "get_app_info" ? info("elevated") : undefined));
    render(<App />);
    expect(await screen.findByTestId("mode-badge")).toHaveTextContent("管理者として実行中");
    expect(screen.getByText("C:\\ProgramData\\Sweeper")).toBeInTheDocument();
    expect(screen.queryByText(/縮退モード/)).not.toBeInTheDocument();
  });

  it("縮退モードでは説明を出す", async () => {
    mockIPC((cmd) => (cmd === "get_app_info" ? info("limited") : undefined));
    render(<App />);
    expect(await screen.findByTestId("mode-badge")).toHaveTextContent("縮退モード");
    expect(screen.getByText(/管理者として起動してください/)).toBeInTheDocument();
  });

  it("取得に失敗したらエラーを出す", async () => {
    mockIPC(() => {
      throw new Error("boom");
    });
    render(<App />);
    expect(await screen.findByRole("alert")).toHaveTextContent("boom");
  });
});
