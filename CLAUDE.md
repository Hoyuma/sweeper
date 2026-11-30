# Sweeper — Windows 11 ディスク掃除アプリ

設計は docs/PLAN.md。迷ったら PLAN.md が正。変える場合は docs/adr/ に理由を残す（ADR は番号付き、却下・置き換えも記録）。

## 絶対ルール（安全）
- 開発中、このPCの実ファイルに対して削除・移動・圧縮・アンインストールを実行しない。
  削除系のテストは tempdir かテスト用VHDの中だけ。実ディスクでの確認は必ず人間に頼む。
- ファイルを消す・動かすコードは sweeper-actions にだけ書き、GuardedPath 型しか受け取らない。
  std::fs::remove_* や DeleteFileW を他のクレートで直接呼ばない（clippy の disallowed_methods で禁止）。
  テストの後片付けは tempfile クレート（TempDir の Drop）に任せる。
- リパースポイント（ジャンクション・シンボリックリンク）は辿らない。
- WinSxS 等のシステムファイルは公式API（DISM、VolumeCaches、powercfg、WMI）経由でのみ扱う。
- 保護ガードを弱める変更は、理由を書いて人間の承認を取ってから。

## 権限（ADR-0001）
- release ビルド（インストーラ）は requireAdministrator、debug ビルドは asInvoker。
- debug で非管理者起動すると縮退モード（通常走査・ユーザー領域のみ）。管理者が必要な機能を試すときは管理者ターミナルで。

## 進め方
- PLAN.md のフェーズ順に進める。完了条件を満たしたら報告して止まる。
- ブランチ → 小さな単位でコミット（Conventional Commits）→ 大きな変更単位で PR（複数の変更をまとめてよい）→ main。
- PR は GitHub Copilot レビューを依頼し、指摘を検討・反映してから Claude がマージしてよい（個人プロジェクト）。
  Copilot をレビュアーに追加できない場合（2026-11 時点でこのアカウントでは不可）は、自動で付く Codex レビューで代える。
  指摘にはコメントで返信し、修正したコミットを示す。マージは squash。
- 各コミットで CI が通る状態を保つ。push 前にローカルで「検査」コマンドを全部通す。
- Win32 を触るコードは必ずテストを付け、unsafe には SAFETY コメントを書く。
- 判断を伴う変更は docs/adr/ に記録する。失敗から得た教訓は下の「教訓」に追記する。

## コマンド
- 依存インストール: pnpm install → pnpm build（初回、Rust のビルド前に必要）
- 開発起動: pnpm tauri dev（debug は非管理者でも起動可）
- テスト: cargo test --workspace / pnpm test
- 検査: cargo fmt --all --check / cargo clippy --workspace --all-targets -- -D warnings / pnpm lint / pnpm typecheck
- テスト用ツリー生成: cargo run -p sweeper-fixtures -- <出力先>

## 規約
- UI文言は日本語、すべて i18n キー経由。コードコメントは日本語可。
- サイズ表示は 1024 単位（Windows と揃える）。
- 「消すとどうなるか」の説明が無いルールは追加しない。
- リポジトリは public。個人情報（氏名・メール・社内パス）をコミットしない。

## 教訓（同じ過ちを繰り返さない）
- Windows マニフェスト（src-tauri/manifests）は ASCII のみ。日本語コメントを入れるとリソースコンパイラで化け、exe が「サイドバイサイド構成が正しくない」(14001) で起動しない。
- pnpm の minimumReleaseAge で弾かれた依存を除外リストに足さない。バージョン範囲を緩めて、条件を満たす版を選ばせる。
- tauri::generate_context! は apps/desktop/dist を要求する。cargo clippy/test の前に pnpm build を一度実行する。
- Bash ツールに渡したヒアドキュメントや python -c の中では `\\` が `\` に潰れ、`\a` `\f` が制御文字になることがある。
  Windows パスなどバックスラッシュを含む編集は Edit/Write ツールで行う（スクリプトが必要なら Write で .py を書いてから実行）。
- 検査を `pnpm lint | tail` のようにパイプで繋ぐと、失敗しても終了コードが tail のものになり `&&` の後ろ（commit・push）が走る。
  検査は出力を捨てて終了コードで判定する（`pnpm lint >/dev/null && ...`）か、`set -o pipefail` を付ける。
- zustand v5 のセレクタで毎回新しい配列・オブジェクトを返す（`Object.values(s.items)` など）と無限再描画になる。元の値を選んでから変換する。
- ユーザーごとの場所（`%LOCALAPPDATA%` など）を暗黙に使わない。会社 PC では別の管理用アカウントで昇格するため、そのプロファイルに書けず起動できなかった（WebView2 の既定の置き場。ADR-0011）。
  既知フォルダ・ユーザーの環境変数・HKCU は `sweeper_core::user::target()`（ログオン中のユーザー）から取る。`known_folder` や `std::env::var`、`HKEY_CURRENT_USER` を直接使わない（ADR-0012）。
- 実機でしか再現しない不具合（別アカウント昇格など）は、仮説を実機で確かめてからリリースする。WebView2 の ACL は推測で 2 回外した（ADR-0011 追記 2）。`WEBVIEW2_USER_DATA_FOLDER` のように作り直さずに試せる方法を先に探す。
