# Sweeper

Windows 11 のディスクを高速にスキャンし、「消してよいもの」をカテゴリ別に見せて、安全に片付けるデスクトップアプリ（開発中）。

- 設計：[docs/PLAN.md](docs/PLAN.md)
- 決定の記録：[docs/adr/](docs/adr/)
- 開発ルール：[CLAUDE.md](CLAUDE.md)
- 使い方：[docs/USAGE.md](docs/USAGE.md)
- リリース手順：[docs/RELEASE.md](docs/RELEASE.md)

## 状態

実装は P7 まで入っている。各フェーズの完了条件のうち、実機・VM での確認が必要なものは未確認。

| フェーズ | 内容 | 状態 |
| --- | --- | --- |
| P0 | 土台（モノレポ、Tauri 雛形、CI、ジャーナル、テスト用ツリー） | 完了 |
| P1 | スキャンと容量の内訳（通常走査・MFT・USN 差分） | 実装済み（±1% と性能は実機で未確認） |
| P2 | 保護ガードとカテゴリ検出 | 完了（ガードのプロパティテスト緑） |
| P3 | 片付けの実行（隔離・復元・履歴） | 実装済み（VM の安全テストは未実施） |
| P4 | アンインストーラ | 実装済み（VM でのサイレント削除は未確認） |
| P5 | 開発キャッシュと重複ファイル | 完了（グループ全選択不可をテストで保証） |
| P6 | システム系と仮想ディスク | 実装済み（VM での「元に戻す」は未確認） |
| P7 | 配布準備 | 実装済み（更新用の鍵の登録と実機ベータは未実施） |

## 開発

必要なもの：Windows 11、Rust stable（MSVC）、Visual Studio Build Tools（C++）、Node.js 24、pnpm（corepack）

```powershell
pnpm install
pnpm build          # 初回のみ。Rust のビルドがフロントエンドの成果物を要求する
pnpm tauri dev      # debug は管理者でなくても起動する（縮退モード）
```

テストと検査：

```powershell
cargo test --workspace
pnpm test
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
pnpm lint
pnpm typecheck
```

テスト用の偽ツリー：`cargo run -p sweeper-fixtures -- tests/fixtures/out --files 10000`

> release ビルドは管理者権限を要求する（[ADR-0001](docs/adr/0001-manifest-per-profile.md)）。

## ライセンス

MIT
