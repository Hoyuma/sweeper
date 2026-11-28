// Rust の command を型付きで呼ぶ薄い層。画面はファイルシステムに直接触らない。
// 対象は ID（スキャン番号・ノード番号）で指定し、パスの解決は Rust 側で行う。
import { Channel, invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";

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

// ---- スキャン（P1） ----

export interface VolumeInfo {
  root: string;
  label: string;
  fileSystem: string;
  kind: "fixed" | "removable";
  total: number;
  free: number;
  isSystem: boolean;
  serial: number;
}

export interface Progress {
  files: number;
  dirs: number;
  bytes: number;
  errors: number;
  elapsedMs: number;
}

export interface Totals {
  size: number;
  alloc: number;
  cloud: number;
  files: number;
  dirs: number;
}

export type ScanState = "running" | "done" | "cancelled" | "failed";

export type ScanMethod = "walk" | "mft";

export interface Summary {
  state: ScanState;
  method: ScanMethod;
  totals: Totals;
  errors: number;
  elapsedMs: number;
}

export type ScanEvent =
  | ({ kind: "progress" } & Progress)
  | { kind: "finished"; summary: Summary; unaccounted: number | null };

export interface ChildRow {
  id: number;
  name: string;
  isDir: boolean;
  size: number;
  alloc: number;
  cloud: number;
  files: number;
  dirs: number;
  modified: number | null;
  link: boolean;
  placeholder: boolean;
  unreadable: boolean;
  hardlink: boolean;
  skipped: boolean;
}

export interface Page<T> {
  items: T[];
  total: number;
  offset: number;
}

export type SortKey = "alloc" | "size" | "name" | "files" | "modified";

export interface Breadcrumb {
  id: number;
  name: string;
}

export interface NodeDetail {
  row: ChildRow;
  path: string;
  breadcrumbs: Breadcrumb[];
}

export interface ExtensionRow {
  ext: string;
  files: number;
  size: number;
  alloc: number;
}

export const ROOT_NODE = 0;

export function getVolumes(): Promise<VolumeInfo[]> {
  return invoke<VolumeInfo[]>("get_volumes");
}

export function startScan(root: string, onEvent: (e: ScanEvent) => void): Promise<number> {
  const ch = new Channel<ScanEvent>();
  ch.onmessage = onEvent;
  return invoke<number>("start_scan", { root, onEvent: ch });
}

export interface CachedScan {
  root: string;
  scanId: number;
  totals: Totals;
  savedAt: number;
  fresh: boolean;
  unaccounted: number | null;
}

export function loadCachedScans(): Promise<CachedScan[]> {
  return invoke<CachedScan[]>("load_cached_scans");
}

export function cancelScan(scanId: number): Promise<void> {
  return invoke("cancel_scan", { scanId });
}

export function listChildren(args: {
  scanId: number;
  nodeId: number;
  sort: SortKey;
  desc: boolean;
  offset: number;
  limit: number;
}): Promise<Page<ChildRow>> {
  return invoke<Page<ChildRow>>("list_children", args);
}

export function getNode(scanId: number, nodeId: number): Promise<NodeDetail> {
  return invoke<NodeDetail>("get_node", { scanId, nodeId });
}

export function searchNodes(
  scanId: number,
  under: number,
  query: string,
  limit: number,
): Promise<Page<ChildRow>> {
  return invoke<Page<ChildRow>>("search_nodes", { scanId, under, query, limit });
}

export function extensionSummary(
  scanId: number,
  under: number,
  limit: number,
): Promise<ExtensionRow[]> {
  return invoke<ExtensionRow[]>("extension_summary", { scanId, under, limit });
}

export function openInExplorer(scanId: number, nodeId: number): Promise<void> {
  return invoke("open_in_explorer", { scanId, nodeId });
}

// ---- 保護とカテゴリ（P2） ----

export type Risk = "safe" | "review" | "system";

export type ProtectKind =
  | "volumeRoot"
  | "system"
  | "systemFile"
  | "registryHive"
  | "profile"
  | "appData"
  | "knownFolder"
  | "syncRoot"
  | "userFolder"
  | "gitRepo";

export interface Settings {
  wizardDone: boolean;
  workFolders: string[];
  unprotected: string[];
  quarantineDays: number;
  includeOtherUsers: boolean;
  quarantineSafeItems: boolean;
}

export interface Discovered {
  path: string;
  kind: ProtectKind;
  source: string;
}

export type DenyReason =
  | { type: "protected"; kind: ProtectKind; matched: string }
  | { type: "invalidPath" }
  | { type: "unavailable" }
  | { type: "gitRepo"; repo: string };

export interface CategorySummary {
  id: string;
  risk: Risk;
  reclaimable: number;
  items: number;
  rules: number;
}

export interface RuleInfo {
  id: string;
  category: string;
  name: string;
  group: string | null;
  risk: Risk;
  explain: string;
  requiresClosed: string[];
  method: "deleteContents" | "deleteDir" | "quarantine" | "handler";
  handler: string | null;
  rebootOk: boolean;
}

export interface Item {
  ruleId: string;
  path: string;
  isDir: boolean;
  size: number;
  alloc: number;
  files: number;
  viaHandler: boolean;
  denied: DenyReason | null;
  needsIndividualCheck: boolean;
  selectedByDefault: boolean;
  sizeUnknown: boolean;
}

export interface Detection {
  id: number;
  categories: CategorySummary[];
  rules: RuleInfo[];
  items: Item[];
  warnings: string[];
}

export function getSettings(): Promise<Settings> {
  return invoke<Settings>("get_settings");
}

export function saveSettings(settings: Settings): Promise<Settings> {
  return invoke<Settings>("save_settings", { settings });
}

export function getProtections(): Promise<Discovered[]> {
  return invoke<Discovered[]>("get_protections");
}

/** 保護に当たれば理由の文字列、当たらなければ null */
export function checkProtection(path: string): Promise<string | null> {
  return invoke<string | null>("check_protection", { path });
}

export function detectCategories(): Promise<Detection> {
  return invoke<Detection>("detect_categories");
}

/** 拒否理由を人が読む文にする（Rust 側の DenyReason の serde 形式） */
export function denyText(d: DenyReason, t: TFunction): string {
  switch (d.type) {
    case "protected":
      return t("deny.protected", { what: t(`protect.${d.kind}`) });
    case "gitRepo":
      return t("deny.gitRepo");
    case "unavailable":
      return t("deny.unavailable");
    default:
      return t("deny.invalid");
  }
}
