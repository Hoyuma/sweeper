//! スキャナ。読み取り専用で、ファイルを変更する API は一切使わない。
//!
//! - [`volumes`]：ドライブ一覧と使用量
//! - [`dir`]：ディレクトリ 1 つ分の一覧（通常走査の基礎）
//! - [`mft`]：MFT 直読み（管理者・NTFS）
//! - [`usn`]：USN ジャーナルによる差分更新（管理者）
//! - [`scan`]：並列の通常走査・MFT の切り替えと進捗・キャンセル

pub mod dir;
pub mod mft;
pub mod scan;
pub mod usn;
pub mod volumes;

pub use scan::{Progress, Scan, ScanMethod, ScanState, SharedIndex, Summary};
pub use volumes::{VolumeInfo, list_volumes};
