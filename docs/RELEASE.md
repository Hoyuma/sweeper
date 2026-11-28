# リリース手順

## 初回だけ：更新用の鍵を作る（人間が行う）

自動更新は Tauri の更新用鍵（minisign）で署名したものだけを受け付ける。秘密鍵はリポジトリに入れない。

1. 手元で鍵を作る（パスワードを付ける）。シェルによって環境変数の書き方が違うので注意
   ```powershell
   # PowerShell
   pnpm tauri signer generate -w "$env:USERPROFILE\.tauri\sweeper.key"
   ```
   ```bat
   :: コマンドプロンプト（cmd）。$env: は使えない
   pnpm tauri signer generate -w %USERPROFILE%\.tauri\sweeper.key
   ```
   `sweeper.key`（秘密鍵）と `sweeper.key.pub`（公開鍵）ができる
2. GitHub のリポジトリ設定に登録する
   - Secrets：`TAURI_SIGNING_PRIVATE_KEY`（秘密鍵ファイルの中身）、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
   - Variables：`SWEEPER_UPDATER_PUBKEY`（公開鍵 `.pub` の中身）
3. 秘密鍵ファイルはパスワードマネージャーなど安全な場所に保管する（無くすと既存の利用者に更新を届けられない）

鍵が無いあいだは、自動更新なしのインストーラが作られる（アプリの「更新を確認」は「この版では無効」と表示）。

## 毎回

1. main が CI 緑であることを確かめる
2. `apps/desktop/src-tauri/tauri.conf.json` と各 `Cargo.toml` の `version` を上げ、PR でマージする
3. タグを打って push する
   ```powershell
   git tag v0.2.0
   git push origin v0.2.0
   ```
4. Actions の「Release」が下書きの Release を作る（インストーラ `Sweeper_x.y.z_x64-setup.exe`、鍵があれば `latest.json` と `.sig`）
5. **自分の PC でインストーラを試してから**、下書きを公開する。公開すると、既存の利用者のアプリが更新を見つける

## 配布の注意

- インストール先は `C:\Program Files\Sweeper`（全ユーザー向け・管理者のみ書き込める場所）。管理者権限で動く exe をユーザーが書き換えられる場所に置かない
- 未署名なので、初回は SmartScreen の「詳細情報」→「実行」が必要。UAC には「不明な発行元」と出る
- 会社の PC への導入は社内 IT ポリシーの確認が先。管理下の PC ではシステム操作が既定で無効になる
