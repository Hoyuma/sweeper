//! 開発キャッシュ（PLAN.md「開発系キャッシュ掃除」）。
//!
//! - [`projects`]：インデックスからプロジェクトの再生成物（node_modules・target・bin/obj・.vs・仮想環境・Unity の Library）を探す
//! - [`tools`]：npm・pnpm・yarn・pip・uv・conda・NuGet・Go・Docker の公式な掃除コマンド（ツールが入っていれば優先）
//!
//! フォルダを消すのは P3 の実行エンジン（ガードと再検証つき）。ここは検出と、外部ツールの起動だけ。

pub mod projects;
pub mod tools;

pub use projects::{DevKind, DevProject, find_projects};
pub use tools::{Tool, ToolOutput, catalog, find_on_path};
