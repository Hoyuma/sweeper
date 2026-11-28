//! テスト用の偽ディレクトリツリー生成。
//!
//! Windows のユーザープロファイルに似た構造を **空のフォルダの中にだけ** 作る。
//! 実ファイルを消すことはない（既存の中身があるフォルダには書かない）。
//!
//! 生成物（`<out>` 配下）：
//! - `Users\Alice\Desktop` `Documents` `Pictures`：保護されるべき個人ファイル（.docx .pdf .jpg .kdbx）
//! - `Users\Alice\Downloads`：古いインストーラ、Documents と同じ中身の重複
//! - `Users\Alice\AppData\Local\Temp`：古い一時ファイル（更新日時を過去に設定）
//! - `Users\Alice\AppData\Local\Google\Chrome\User Data\Default\Cache` など：ブラウザキャッシュ
//! - `Users\Alice\source\webapp`：`.git` と `.gitignore` 付きのリポジトリ、`node_modules` と `target`
//! - `Users\Alice\AppData\Local\BulkCache`：件数を稼ぐ大量の小ファイル（`--files` で調整）
//! - ハードリンク 1 組、Documents を指すジャンクション 1 つ（辿ってはいけない）
//!
//! 生成結果は [`Manifest`] として返し、`<out>\manifest.json` にも保存する。

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

#[derive(Debug, Clone)]
pub struct Options {
    /// BulkCache に作る小ファイルの数
    pub bulk_files: usize,
    /// 乱数の種（同じ種なら同じツリー）
    pub seed: u64,
    /// ジャンクションを作るか（`mklink /J` を使う）
    pub junction: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            bulk_files: 1_000,
            seed: 42,
            junction: true,
        }
    }
}

/// 生成したものの一覧。テストの期待値に使う。
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// 作った通常ファイルの数（ハードリンクの 2 本目は含めない）
    pub files: usize,
    /// 作ったディレクトリの数（ルート自身は含めない）
    pub dirs: usize,
    /// 通常ファイルの合計バイト数（ハードリンクは 1 回だけ数える）
    pub total_bytes: u64,
    /// 保護されるべき個人ファイル
    pub protected: Vec<PathBuf>,
    /// 安全に消せるキャッシュ類（ディレクトリ単位）
    pub caches: Vec<PathBuf>,
    /// 中身が同じファイルの組
    pub duplicates: Vec<Vec<PathBuf>>,
    /// ハードリンクの組（同じ実体）
    pub hardlinks: Vec<(PathBuf, PathBuf)>,
    /// ジャンクション（リンク, 指す先）
    pub junctions: Vec<(PathBuf, PathBuf)>,
    /// .gitignore で除外された開発キャッシュ
    pub dev_caches: Vec<PathBuf>,
}

/// `out` に偽ツリーを作る。`out` は存在しないか空である必要がある。
pub fn generate(out: &Path, opts: &Options) -> io::Result<Manifest> {
    if out.exists() && fs::read_dir(out)?.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("出力先が空ではありません: {}", out.display()),
        ));
    }
    fs::create_dir_all(out)?;
    let mut g = Gen {
        root: out.to_path_buf(),
        rng: Rng(opts.seed.max(1)),
        m: Manifest::default(),
    };
    g.build(opts)?;
    let manifest = g.m;
    fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(manifest)
}

struct Gen {
    root: PathBuf,
    rng: Rng,
    m: Manifest,
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

impl Gen {
    fn build(&mut self, opts: &Options) -> io::Result<()> {
        let home = PathBuf::from("Users").join("Alice");

        // 個人ファイル（保護対象）
        for (dir, name, size) in [
            ("Desktop", "見積書.docx", 48_000),
            ("Documents", "契約書.pdf", 320_000),
            ("Documents", "passwords.kdbx", 8_000),
            ("Pictures", "IMG_0001.jpg", 2_400_000),
        ] {
            let p = self.file(&home.join(dir).join(name), size, None)?;
            self.m.protected.push(p);
        }

        // 重複：Documents と Downloads に同じ中身
        let content = self.bytes(1_500_000);
        let a = self.file_with(&home.join("Documents").join("資料.zip"), &content, None)?;
        let b = self.file_with(&home.join("Downloads").join("資料.zip"), &content, None)?;
        let c = self.file_with(
            &home.join("Downloads").join("資料 (1).zip"),
            &content,
            Some(200 * DAY),
        )?;
        self.m.protected.push(a.clone());
        self.m.duplicates.push(vec![a, b, c]);

        // ダウンロードの放置物
        self.file(
            &home.join("Downloads").join("setup-tool-1.2.3.exe"),
            5_000_000,
            Some(400 * DAY),
        )?;

        // 一時ファイル（古いもの・新しいもの）
        let temp = home.join("AppData").join("Local").join("Temp");
        for i in 0..20 {
            let age = if i % 2 == 0 { Some(3 * DAY) } else { None };
            self.file(&temp.join(format!("tmp{i:04}.tmp")), 10_000 + i * 1000, age)?;
        }
        self.m.caches.push(self.root.join(&temp));

        // ブラウザキャッシュ
        let chrome = home
            .join("AppData")
            .join("Local")
            .join("Google")
            .join("Chrome")
            .join("User Data");
        for profile in ["Default", "Profile 1"] {
            for cache in ["Cache", "Code Cache", "GPUCache"] {
                let dir = chrome.join(profile).join(cache);
                for i in 0..5 {
                    self.file(&dir.join(format!("data_{i}")), 64_000, None)?;
                }
                self.m.caches.push(self.root.join(&dir));
            }
            // 消してはいけない兄弟（ログイン情報など）
            let p = self.file(&chrome.join(profile).join("Login Data"), 40_000, None)?;
            self.m.protected.push(p);
        }

        // Git リポジトリと開発キャッシュ
        let repo = home.join("source").join("webapp");
        self.file_with(
            &repo.join(".git").join("HEAD"),
            b"ref: refs/heads/main\n",
            None,
        )?;
        self.file_with(&repo.join(".gitignore"), b"node_modules/\ntarget/\n", None)?;
        let src = self.file(&repo.join("src").join("main.ts"), 2_000, None)?;
        self.m.protected.push(src);
        for i in 0..30 {
            self.file(
                &repo
                    .join("node_modules")
                    .join(format!("pkg{i}"))
                    .join("index.js"),
                3_000,
                None,
            )?;
        }
        self.file(
            &repo.join("target").join("debug").join("app.exe"),
            900_000,
            None,
        )?;
        self.m
            .dev_caches
            .push(self.root.join(&repo).join("node_modules"));
        self.m.dev_caches.push(self.root.join(&repo).join("target"));

        // ハードリンク（同じ実体を 2 か所から）
        let original = self.file(
            &home.join("AppData").join("Local").join("shared.bin"),
            700_000,
            None,
        )?;
        let link = self
            .root
            .join(&home)
            .join("AppData")
            .join("Roaming")
            .join("shared-link.bin");
        self.ensure_dir(link.parent().expect("親がある"))?;
        fs::hard_link(&original, &link)?;
        self.m.hardlinks.push((original, link));

        // ジャンクション（スキャナ・ガードは辿ってはいけない）
        if opts.junction {
            let target = self.root.join(&home).join("Documents");
            let jlink = self
                .root
                .join(&home)
                .join("AppData")
                .join("Local")
                .join("DocsJunction");
            make_junction(&jlink, &target)?;
            self.m.junctions.push((jlink, target));
        }

        // 件数を稼ぐ小ファイル
        let bulk = home.join("AppData").join("Local").join("BulkCache");
        for i in 0..opts.bulk_files {
            let dir = bulk.join(format!("d{:03}", i / 100));
            let size = 512 + self.rng.below(16 * 1024) as usize;
            self.file(&dir.join(format!("f{i:06}.bin")), size, None)?;
        }
        if opts.bulk_files > 0 {
            self.m.caches.push(self.root.join(&bulk));
        }
        Ok(())
    }

    fn ensure_dir(&mut self, abs: &Path) -> io::Result<()> {
        if abs.is_dir() {
            return Ok(());
        }
        if let Some(parent) = abs.parent()
            && parent != self.root
            && parent.starts_with(&self.root)
        {
            self.ensure_dir(parent)?;
        }
        fs::create_dir(abs)?;
        self.m.dirs += 1;
        Ok(())
    }

    fn bytes(&mut self, size: usize) -> Vec<u8> {
        let mut v = vec![0u8; size];
        for chunk in v.chunks_mut(8) {
            let r = self.rng.next().to_le_bytes();
            chunk.copy_from_slice(&r[..chunk.len()]);
        }
        v
    }

    fn file(&mut self, rel: &Path, size: usize, age: Option<Duration>) -> io::Result<PathBuf> {
        let data = self.bytes(size);
        self.file_with(rel, &data, age)
    }

    fn file_with(&mut self, rel: &Path, data: &[u8], age: Option<Duration>) -> io::Result<PathBuf> {
        let abs = self.root.join(rel);
        self.ensure_dir(abs.parent().expect("親がある"))?;
        let mut f = File::create_new(&abs)?;
        f.write_all(data)?;
        if let Some(age) = age {
            f.set_modified(SystemTime::now() - age)?;
        }
        self.m.files += 1;
        self.m.total_bytes += data.len() as u64;
        Ok(abs)
    }
}

/// `mklink /J`（管理者権限不要）でジャンクションを作る。
fn make_junction(link: &Path, target: &Path) -> io::Result<()> {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "ジャンクションの作成に失敗しました: {}",
            link.display()
        )))
    }
}

/// xorshift64*（依存を増やさないための決定的な乱数）
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    #[test]
    fn generates_expected_structure() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("tree");
        let m = generate(
            &out,
            &Options {
                bulk_files: 250,
                ..Default::default()
            },
        )
        .unwrap();

        assert!(m.files > 250);
        assert!(m.protected.iter().all(|p| p.is_file()));
        assert!(m.caches.iter().all(|p| p.is_dir()));
        assert!(m.dev_caches.iter().all(|p| p.is_dir()));
        assert!(out.join("manifest.json").is_file());

        // 重複は同じ中身
        let group = &m.duplicates[0];
        let first = fs::read(&group[0]).unwrap();
        for p in &group[1..] {
            assert_eq!(fs::read(p).unwrap(), first);
        }

        // ハードリンクはリンク数 2
        let (a, _) = &m.hardlinks[0];
        let meta = fs::metadata(a).unwrap();
        assert_eq!(meta.len(), 700_000);

        // ジャンクションはリパースポイント
        let (j, _) = &m.junctions[0];
        let attrs = fs::symlink_metadata(j).unwrap().file_attributes();
        assert_ne!(attrs & FILE_ATTRIBUTE_REPARSE_POINT, 0);

        // 古いファイルは更新日時が過去
        let old = out.join(r"Users\Alice\Downloads\setup-tool-1.2.3.exe");
        let age = SystemTime::now()
            .duration_since(fs::metadata(old).unwrap().modified().unwrap())
            .unwrap();
        assert!(age > 300 * DAY);
    }

    #[test]
    fn deterministic_for_same_seed() {
        let dir = tempfile::tempdir().unwrap();
        let opts = Options {
            bulk_files: 50,
            junction: false,
            ..Default::default()
        };
        let a = generate(&dir.path().join("a"), &opts).unwrap();
        let b = generate(&dir.path().join("b"), &opts).unwrap();
        assert_eq!(a.files, b.files);
        assert_eq!(a.dirs, b.dirs);
        assert_eq!(a.total_bytes, b.total_bytes);
    }

    #[test]
    fn refuses_non_empty_output() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("keep.txt"), b"x").unwrap();
        let err = generate(dir.path(), &Options::default()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(dir.path().join("keep.txt").is_file());
    }
}
