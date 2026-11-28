# ADR-0001: 管理者マニフェストは release ビルドのみ

- 状態: 採用
- 日付: 2026-11-28

## 背景
PLAN.md は単一プロセス＋`requireAdministrator` を採用している。常に付けると、非管理者のターミナルから
`pnpm tauri dev` を実行したときに exe の起動が ERROR_ELEVATION_REQUIRED (740) で失敗し、日常の開発と
E2E（tauri-driver）が難しくなる。

## 決定
- release プロファイル: `requireAdministrator`（配布物・インストーラはこれ）
- debug プロファイル: `asInvoker`。非管理者なら縮退モード（PLAN.md の「未昇格でも動く縮退モード」）で動く
- 実行時に `is_elevated()` で判定し、画面に権限状態を表示する

## 理由・代替案
- 常に requireAdministrator：計画どおりだが dev が管理者ターミナル必須になる
- 2プロセス構成：PLAN.md が UAC 回避の穴を理由に却下済み

## 影響
- 縮退モードは debug で常に試せるので、むしろテストしやすくなる
- 管理者が必要な機能（MFT直読みなど）の確認は管理者ターミナルから `pnpm tauri dev`
