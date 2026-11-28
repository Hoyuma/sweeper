# Sweeper

Windows 11 のディスクを高速にスキャンし、「消してよいもの」をカテゴリ別に見せて、安全に片付けるデスクトップアプリ（開発中）。

- 設計：[docs/PLAN.md](docs/PLAN.md)
- 決定の記録：[docs/adr/](docs/adr/)
- 開発ルール：[CLAUDE.md](CLAUDE.md)

## 状態

| フェーズ | 内容 | 状態 |
| --- | --- | --- |
| P0 | 土台（モノレポ、Tauri 雛形、CI、ジャーナル、テスト用ツリー） | 完了 |
| P1 | スキャンと容量の内訳（読み取り専用） | 未着手 |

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
