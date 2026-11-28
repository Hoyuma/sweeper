// Rust の command を型付きで呼ぶ薄い層。画面はファイルシステムに直接触らない。
import { invoke } from "@tauri-apps/api/core";

export type RunMode = "elevated" | "limited";

export interface AppInfo {
  version: string;
  mode: RunMode;
  dataDir: string;
  logDir: string;
}

export function getAppInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("get_app_info");
}
