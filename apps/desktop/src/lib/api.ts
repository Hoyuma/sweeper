// Rust の command を型付きで呼ぶ薄い層。画面はファイルシステムに直接触らない。
// 対象は ID（スキャン番号・ノード番号）で指定し、パスの解決は Rust 側で行う。
import { Channel, invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";

export type RunMode = "elevated" | "limited";

/** 対象ユーザー（別アカウントで昇格しているか。ADR-0012） */
export interface UserSummary {
  name: string;
  processName: string;
  otherAccount: boolean;
}

export interface AppInfo {
  version: string;
  mode: RunMode;
  dataDir: string;
  logDir: string;
  user: UserSummary;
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
  /** 重複ファイルに限って削除（隔離）を許可するフォルダ（ADR-0010） */
  dupAllowedFolders: string[];
  quarantineDays: number;
  includeOtherUsers: boolean;
  quarantineSafeItems: boolean;
  allowSystemOnManaged: boolean;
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

// ---- 片付けの実行（P3） ----

export type CartEntry =
  | { kind: "rule"; ruleId: string; path: string }
  | { kind: "manual"; scanId: number; nodeId: number }
  | { kind: "leftover"; path: string }
  | { kind: "dev"; path: string }
  | { kind: "duplicate"; hash: string; path: string };

export type PlanAction = "delete" | "deleteContents" | "quarantine";

export interface PlanRow {
  path: string;
  action: PlanAction;
  alloc: number;
  source: string;
  requiresClosed: string[];
}

export interface PlanView {
  id: number;
  items: PlanRow[];
  rejected: { path: string; reason: string }[];
  deleteBytes: number;
  quarantineBytes: number;
  runningApps: string[];
}

export type Skip =
  | { type: "denied"; reason: string }
  | { type: "changed"; what: "replaced" | "modified" | "kindChanged" }
  | { type: "appRunning"; apps: string[] }
  | { type: "nothingRemoved" }
  | { type: "cancelled" };

export type Outcome =
  | { kind: "done"; freed: number; report: { files: number; dirs: number; skipped: number } }
  | { kind: "quarantined"; bytes: number }
  | { kind: "scheduled" }
  | { kind: "skipped"; reason: Skip }
  | { kind: "failed"; message: string };

export interface ItemProgress {
  index: number;
  total: number;
  path: string;
  outcome: Outcome;
}

export interface RunSummary {
  operationId: string;
  done: number;
  quarantined: number;
  scheduled: number;
  skipped: number;
  failed: number;
  freed: number;
  quarantinedBytes: number;
}

export type RunEvent =
  | ({ kind: "item" } & ItemProgress)
  | { kind: "finished"; summary: RunSummary }
  | { kind: "failed"; message: string };

export interface Operation {
  id: string;
  kind: "cleanup" | "uninstall" | "system" | "restore" | "purge";
  status: "running" | "completed" | "partial" | "failed" | "cancelled";
  startedAt: number;
  finishedAt: number | null;
  summary: string | null;
}

export interface JournalEntry {
  id: number;
  target: string;
  targetKind: string;
  method: string;
  result: "pending" | "done" | "skipped" | "failed" | "restored" | "purged";
  allocBytes: number | null;
  reason: string | null;
}

export interface QuarantineRow {
  entryId: number;
  original: string;
  isDir: boolean;
  alloc: number;
  quarantinedAt: number;
  daysLeft: number;
}

export function buildPlan(entries: CartEntry[]): Promise<PlanView> {
  return invoke<PlanView>("build_plan", { entries });
}

export function executePlan(planId: number, onEvent: (e: RunEvent) => void): Promise<void> {
  const ch = new Channel<RunEvent>();
  ch.onmessage = onEvent;
  return invoke("execute_plan", { planId, onEvent: ch });
}

/** 片付けを実行中か（画面の状態を失ったときの確かめ用）。 */
export function cleanupRunning(): Promise<boolean> {
  return invoke<boolean>("cleanup_running");
}

export function cancelCleanup(): Promise<void> {
  return invoke("cancel_cleanup");
}

export function listOperations(limit: number): Promise<Operation[]> {
  return invoke<Operation[]>("list_operations", { limit });
}

export function operationEntries(operationId: string): Promise<JournalEntry[]> {
  return invoke<JournalEntry[]>("operation_entries", { operationId });
}

export function listQuarantine(): Promise<QuarantineRow[]> {
  return invoke<QuarantineRow[]>("list_quarantine");
}

export function restoreQuarantined(entryId: number): Promise<void> {
  return invoke("restore_quarantined", { entryId });
}

export function purgeQuarantined(entryId: number | null): Promise<number> {
  return invoke<number>("purge_quarantined", { entryId });
}

// ---- アンインストーラ（P4） ----

export type InstallerKind = "msi" | "inno" | "nsis" | "store" | "other";

export interface AppRow {
  id: string;
  name: string;
  publisher: string;
  version: string;
  installLocation: string | null;
  estimatedSize: number | null;
  installDate: string | null;
  kind: InstallerKind;
  silent: boolean;
  source: "hklm64" | "hklm32" | "hkcu" | "store";
  noRemove: boolean;
  broken: boolean;
  lastUsed: number | null;
}

export type Confidence = "high" | "medium" | "low";

export interface LeftoverRow {
  path: string;
  confidence: Confidence;
  app: string | null;
  reason: string;
  alloc: number;
  denied: string | null;
}

export type UninstallResult =
  | { kind: "success" }
  | { kind: "rebootRequired" }
  | { kind: "alreadyRemoved" }
  | { kind: "cancelled" }
  | { kind: "failed"; code: number }
  | { kind: "timeout" }
  | { kind: "couldNotStart"; message: string };

export type PointResult =
  | { kind: "created"; sequence: number }
  | { kind: "protectionOff" }
  | { kind: "failed"; code: number };

export type UninstallEvent =
  | { kind: "restorePoint"; result: PointResult }
  | { kind: "started"; id: string; name: string; silent: boolean }
  | { kind: "finished"; id: string; result: UninstallResult }
  | { kind: "done"; leftovers: LeftoverRow[] };

export function listApps(): Promise<AppRow[]> {
  return invoke<AppRow[]>("list_apps");
}

export function measureApps(ids: string[]): Promise<Record<string, number>> {
  return invoke<Record<string, number>>("measure_apps", { ids });
}

export function uninstallApps(ids: string[], onEvent: (e: UninstallEvent) => void): Promise<void> {
  const ch = new Channel<UninstallEvent>();
  ch.onmessage = onEvent;
  return invoke("uninstall_apps", { ids, onEvent: ch });
}

export function detectLeftovers(): Promise<LeftoverRow[]> {
  return invoke<LeftoverRow[]>("detect_leftovers");
}

export function removeBrokenEntry(id: string): Promise<string> {
  return invoke<string>("remove_broken_entry", { id });
}

export function exportAppList(format: "json" | "csv"): Promise<string> {
  return invoke<string>("export_app_list", { format });
}

// ---- 開発キャッシュと重複（P5） ----

export type DevKind = "nodeModules" | "rustTarget" | "dotnetBuild" | "vsCache" | "pythonVenv" | "unityLibrary";

export interface DevProjectRow {
  path: string;
  projectDir: string;
  projectName: string;
  kind: DevKind;
  risk: Risk;
  lastModified: number | null;
  alloc: number;
  explain: string;
  preselect: boolean;
}

export interface ToolRow {
  id: string;
  name: string;
  exe: string;
  args: string[];
  risk: Risk;
  explain: string;
  installed: boolean;
  /** 実行の前提を満たすか（Docker ならエンジンが動いている）。未インストールなら false */
  ready: boolean;
  cacheBytes: number | null;
}

export interface ToolOutput {
  success: boolean;
  code: number | null;
  output: string;
  timedOut: boolean;
}

export interface DupFile {
  path: string;
  modified: number | null;
  /** 保護フォルダの中で、消せない */
  protected: boolean;
  /** 保護フォルダの中だが、重複の削除を許可したフォルダなので消せる */
  allowed: boolean;
  inDownloads: boolean;
}

export interface DupGroup {
  hash: string;
  size: number;
  files: DupFile[];
  wasted: number;
}

export type DupEvent =
  | { kind: "progress"; stage: number; candidates: number; hashed: number; hashedBytes: number }
  | { kind: "done"; groups: DupGroup[] };

export function findDevProjects(): Promise<DevProjectRow[]> {
  return invoke<DevProjectRow[]>("find_dev_projects");
}

export function listDevTools(): Promise<ToolRow[]> {
  return invoke<ToolRow[]>("list_dev_tools");
}

export function runDevTool(id: string): Promise<ToolOutput> {
  return invoke<ToolOutput>("run_dev_tool", { id });
}

export function findDuplicates(scanId: number, minSize: number, onEvent: (e: DupEvent) => void): Promise<void> {
  const ch = new Channel<DupEvent>();
  ch.onmessage = onEvent;
  return invoke("find_duplicates", { scanId, minSize, onEvent: ch });
}

export function cancelDuplicates(): Promise<void> {
  return invoke("cancel_duplicates");
}

export interface AllowDupFolderResult {
  settings: Settings;
  /** 保護の状態を付け直した重複グループ */
  groups: DupGroup[];
}

/** 重複の削除を許可するフォルダを足す（設定の読み・足し・保存は Rust 側でまとめて行う）。 */
export function allowDupFolder(folder: string): Promise<AllowDupFolderResult> {
  return invoke<AllowDupFolderResult>("allow_dup_folder", { folder });
}

// ---- システム（P6） ----

export type HibernateState = "off" | "reduced" | "full";

export interface SystemStatus {
  elevated: boolean;
  managed: boolean;
  systemOpsAllowed: boolean;
  hibernate: HibernateState;
  hiberfilBytes: number | null;
  pagefileBytes: number | null;
  searchIndexBytes: number | null;
  shadowCopies: { id: string; volume: string; created: string }[];
  virtualDisks: { path: string; owner: string; size: number }[];
  handlers: string[];
}

export interface SystemAnalysis {
  enabled: boolean | null;
  componentStore: {
    explorerSize: number | null;
    actualSize: number | null;
    reclaimablePackages: number | null;
    cleanupRecommended: boolean | null;
  } | null;
}

export type SystemAction =
  | { kind: "cleanupHandlers"; names: string[] }
  | { kind: "componentCleanup" }
  | { kind: "emptyRecycleBin" }
  | { kind: "setHibernate"; state: HibernateState }
  | { kind: "setReservedStorage"; enabled: boolean }
  | { kind: "deleteOldShadows" }
  | { kind: "compactVhd"; path: string };

export interface ActionResult {
  restorePoint: PointResult | null;
  success: boolean;
  message: string;
  undoEntry: number | null;
}

export function systemStatus(): Promise<SystemStatus> {
  return invoke<SystemStatus>("system_status");
}

export function analyzeSystem(): Promise<SystemAnalysis> {
  return invoke<SystemAnalysis>("analyze_system");
}

export function runSystemAction(action: SystemAction): Promise<ActionResult> {
  return invoke<ActionResult>("run_system_action", { action });
}

export function undoSystemChange(entryId: number): Promise<void> {
  return invoke("undo_system_change", { entryId });
}

// ---- 配布（P7） ----

export type UpdateStatus =
  | { kind: "disabled" }
  | { kind: "upToDate" }
  | { kind: "available"; version: string; notes: string | null };

export function checkUpdate(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>("check_update");
}

export function installUpdate(): Promise<void> {
  return invoke("install_update");
}

export function exportDiagnostics(): Promise<string> {
  return invoke<string>("export_diagnostics");
}
