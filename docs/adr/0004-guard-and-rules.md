# ADR-0004: 保護ガードとルールパックの細部

- 状態: 採用
- 日付: 2026-11-28

## 背景
P2 の実装で PLAN.md に書かれていない判断が必要になった。

## 決定
1. **.gitignore の判定は `ignore` クレート**：ADR-0002 では `gix` を挙げたが、必要なのは .gitignore の一致判定だけで、
   `gix` は依存が大きい。ripgrep の `ignore::gitignore` で、リポジトリ直下から対象の親までの .gitignore と
   `.git/info/exclude` を読む（グローバル除外は読まない＝保護が強くなる側）。
2. **開発キャッシュの例外は名前の一覧と .gitignore の両方**：`node_modules` `target` などの名前のフォルダで、
   かつ無視されているものの配下だけ許す。名前だけ・無視だけでは許さない。`.git` の中は常に不可。
3. **保護フォルダの祖先も保護**：`D:\Data` が `D:\Data\Work`（業務フォルダ）を含むなら `D:\Data` も拒否する。
   祖先を消すことは保護フォルダを消すことと同じため。システムフォルダ（例：`C:\ProgramData` ⊃ Sweeper のデータ）も同様。
4. **他ユーザーの個人フォルダも汎用で守る**：`<Users>\<誰か>\{Desktop,Documents,Pictures,Videos,Music,OneDrive}` は
   既知フォルダの実パスとは別に字句で保護する（家族 PC で他ユーザーの既知フォルダの実パスは取れないため）。
   プロファイルのフォルダそのもの（`C:\Users\x`）と `C:\Users` は絶対保護。
5. **ハイブ名はどこでも絶対保護**：`ntuser.*` と `usrclass.dat*` は場所を問わず拒否。
6. **Windows フォルダ配下のルールは公式手段のみ**：`%WINDIR%` を指すルール（Windows\Temp、Minidump など）は
   `handler:` でしか書けない（同梱ルールのテストで保証）。ガードの絶対保護と矛盾しない。
7. **ルールの検証を厳しめに**：explain 必須（8 文字以上）、`safe` は `regenerable` のみ、`system` は handler のみ、
   `review` は quarantine か handler、`all-users` は再生成キャッシュのみ、`..` と `**` は禁止。
8. **WinSxS の大きさは測らない**：ハードリンクのため通常走査では過大になる。P6 で DISM の分析結果を使う（画面では「実行前に分析」）。
9. **`DenyReason` の JSON タグは `type`**：`Protection.kind` と衝突するため。

## 影響
- P3 の実行エンジンは、実行直前に `Guard::check` をもう一度呼び、`FileIdentity` が検出時と一致するときだけ消す。
- ユーザー定義ルールは同梱ルールと同じ ID を使えない（上書き不可）。
