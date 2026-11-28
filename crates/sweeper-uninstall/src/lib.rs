//! アンインストーラ（PLAN.md「アンインストーラ」）。
//!
//! - [`inventory`]：Win32（レジストリ）と Store のアプリ一覧
//! - [`command`]：サイレント実行のコマンド組み立てと実行（実行はテストからは呼ばない）
//! - [`leftovers`]：残骸の検出（一致度つき。消すときは P3 の実行エンジンで隔離）
//! - [`broken`]：壊れた項目の除去（.reg に書き出してから）
//! - [`usage`]：最終使用日（Prefetch から推定）
//! - [`export`]：再インストール用リストの書き出し

pub mod broken;
pub mod command;
pub mod export;
pub mod inventory;
pub mod leftovers;
pub mod usage;

pub use command::{InstallerKind, RunResult, UninstallCommand};
pub use inventory::{AppEntry, Source};
pub use leftovers::{Confidence, Leftover};
