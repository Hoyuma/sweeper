//! Sweeper の共通基盤。
//!
//! - [`error`]：共通エラー型
//! - [`path`]：字句レベルのパス正規化（実体解決は sweeper-guard が担当）
//! - [`size`]：1024 単位のサイズ表記
//! - [`risk`]：リスク区分
//! - [`acl`]：ACL（SDDL）の読み書き
//! - [`env`]：権限判定と既知フォルダ・データ置き場
//! - [`user`]：対象ユーザー（別アカウントで昇格したときはログオン中のユーザー。ADR-0012）

pub mod acl;
pub mod env;
pub mod error;
pub mod path;
pub mod risk;
pub mod size;
pub mod user;

pub use error::{CoreError, Result};
pub use path::NormalizedPath;
pub use risk::Risk;
