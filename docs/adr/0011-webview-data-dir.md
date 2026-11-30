# ADR-0011: WebView2 のデータ置き場をアプリのデータ置き場の下に置く

- 状態: 採用
- 日付: 2026-11-30

## 背景
会社 PC で release ビルドを起動すると「データ ディレクトリを作成できませんでした」
（`C:\Users\<昇格用アカウント>\AppData\Local\app.sweeper.desktop\EBWebView` に書けない）と出て起動できなかった。

- release ビルドは requireAdministrator（ADR-0001）。
- その PC ではログオン中のアカウントに管理者権限が無く、UAC で**別の管理用アカウント**の資格情報を入れて昇格する。
  このときプロセスは管理用アカウントとして動き、`%LOCALAPPDATA%` も管理用アカウントのものになる。
- 管理用アカウントは昇格専用で、プロファイル配下（`AppData\Local`）へのフォルダ作成がポリシーで禁止されている。
- Tauri は WebView2 のデータ置き場を既定で「起動ユーザーの `%LOCALAPPDATA%\<identifier>`」にする。
  アプリのデータ（ジャーナル・インデックス・ログ）は ADR-0002 で既に `%ProgramData%\Sweeper` にしていたが、
  WebView2 だけが既定のままだった。

個人 PC では「ログオンユーザー自身が管理者で、UAC は［はい］だけ」なので同じプロファイルのまま動き、問題が出なかった。

## 決定
WebView2 のデータ置き場（`EBWebView` 一式）を、アプリのデータ置き場の下の `WebView` に置く。

| モード | データ置き場 | WebView2 |
| --- | --- | --- |
| 管理者 | `%ProgramData%\Sweeper` | `%ProgramData%\Sweeper\WebView` |
| 縮退（debug の非管理者） | `%LOCALAPPDATA%\Sweeper` | `%LOCALAPPDATA%\Sweeper\WebView` |

- 実装：`tauri.conf.json` のメインウィンドウを `create: false` にし、`setup` で
  `WebviewWindowBuilder::from_config(..).data_directory(..)` で作る。パスは `sweeper_core::env::webview_dir`。
  （設定ファイルの `dataDirectory` は `localDataDir` からの相対なので使えない）
- ACL：`WebView` は継承を切り、Administrators・SYSTEM・**起動したユーザー本人**にフルコントロール
  （`sweeper_core::acl::webview_sddl`）。起動のたびに付け直すので、別の管理者アカウントで昇格しても使える。
  Users 全体には書き込ませない（下の「追記」）。

## 理由・代替案
- **案A：普段は利用者アカウントで動かし、必要な操作のときだけ昇格する（採らない）**
  WebView2 のデータは利用者のプロファイルに置けて筋は良い。ただし ADR-0001 の「インストーラ版は常に管理者」を崩し、
  画面プロセスと昇格したワーカープロセスの二重構成（プロセス間通信・権限ごとの機能の出し分け）が必要になる。
  影響が大きく、この不具合の修正としては過大。将来必要になったら別 ADR で検討する。
- **案B：`%ProgramData%\Sweeper\WebView`（採用）**
  どのアカウントで昇格しても、そのマシン共通の場所になる。既存のデータ置き場と揃い、
  アンインストール・診断情報の取り出しでも一か所を見ればよい。
- **案C：`%TEMP%` 等**：昇格用アカウントの `%TEMP%` もプロファイル配下なので同じ問題が起きる。
- **案D：環境変数 `WEBVIEW2_USER_DATA_FOLDER`**：効果は同じだが、プロセス全体の環境変数を書き換える必要があり
  （Rust 2024 では `set_var` が unsafe）、Tauri の API で済むので採らない。

## 影響
- 画面側は localStorage 等を使っていないので、置き場が変わっても失うデータは無い。
- 旧バージョンが作った `%LOCALAPPDATA%\app.sweeper.desktop` は残る（アプリからは消さない）。不要なら手で消してよい。
## 追記（2026-11-30、v0.1.4 の実機確認）
v0.1.4 では `WebView` も `%ProgramData%\Sweeper` の ACL（Administrators と SYSTEM のみ）を継承させていたが、
会社 PC で `C:\ProgramData\Sweeper\WebView\EBWebView` に対して同じ「データ ディレクトリを作成できませんでした」が出た。

- `WebView` フォルダ自体は作られていた（Sweeper 本体は書けている）。
- 環境変数 `WEBVIEW2_USER_DATA_FOLDER` で、ProgramData の既定の ACL（Users に読み取り＋作成）を継承した
  フォルダを指定すると起動できた。→ 原因は ACL。WebView2 の本体は Administrators の権限では読み書きしていない
  （Administrators を無効にしたトークンで動いていると考えられる）。

対応として、Users 全体ではなく起動したユーザー本人の SID を足す。ProgramData の既定の ACL を継承させれば
動くことは確かめたが、それだと一般ユーザーが、管理者で動く画面のキャッシュを書き換えられてしまう。
本人だけに許すなら、Tauri の既定（本人の `%LOCALAPPDATA%`）より緩くならない。
