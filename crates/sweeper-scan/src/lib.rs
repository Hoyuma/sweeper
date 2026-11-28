//! スキャナ。読み取り専用で、ファイルを変更する API は一切使わない。
//!
//! - [`volumes`]：ドライブ一覧と使用量
//! - [`dir`]：ディレクトリ 1 つ分の一覧（通常走査の基礎）
//! - [`scan`]：並列の通常走査と進捗・キャンセル

pub mod dir;
pub mod scan;
pub mod volumes;

pub use scan::{Progress, Scan, ScanState, SharedIndex, Summary};
pub use volumes::{VolumeInfo, list_volumes};
