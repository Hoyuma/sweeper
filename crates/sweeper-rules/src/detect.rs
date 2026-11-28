//! ルールに一致するものを見つけて大きさを測り、ガードの判定を添える。読み取りのみ。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sweeper_core::{NormalizedPath, Risk};
use sweeper_guard::{DenyReason, Guard, Verdict};
use sweeper_index::flags;
use sweeper_scan::Scan;

use crate::expand::{Vars, expand, other_profiles};
use crate::rule::{Method, Rule, Scope};

/// 検出した 1 件。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub rule_id: String,
    pub path: String,
    pub is_dir: bool,
    /// 対象になる量（min_age_hours より古いものだけ）
    pub size: u64,
    pub alloc: u64,
    pub files: u64,
    /// 公式手段（handler）で消すもの。ガードは通さない（実行も公式手段）
    pub via_handler: bool,
    /// ガードの拒否理由（拒否なら選べない）
    pub denied: Option<DenyReason>,
    /// 大事な拡張子なので自動では選ばない
    pub needs_individual_check: bool,
    /// 既定で選択するか（リスクが安全で、拒否されておらず、個別チェック不要）
    pub selected_by_default: bool,
    /// 大きさは実行前の分析で分かる（WinSxS など。通常走査ではハードリンクのため測れない）
    pub size_unknown: bool,
}

/// カテゴリの要約（ホームのカード）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategorySummary {
    pub id: String,
    /// カテゴリ内でいちばん高いリスク
    pub risk: Risk,
    /// 選べるもの（拒否されていない）の合計
    pub reclaimable: u64,
    pub items: usize,
    pub rules: usize,
}

/// 検出のオプション。
#[derive(Debug, Clone, Default)]
pub struct DetectOptions {
    /// 他ユーザーのプロファイルも対象にする（既定オフ）
    pub include_other_users: bool,
}

/// すべてのルールを検出する。
pub fn detect_all(rules: &[Rule], guard: &Guard, opts: &DetectOptions) -> Vec<Item> {
    let vars = Vars::current();
    let mut profiles = vec![vars.clone()];
    if opts.include_other_users
        && let (Some(home), Some(users)) = (
            vars.0.get("USERPROFILE").map(Path::new),
            vars.0
                .get("USERPROFILE")
                .and_then(|h| Path::new(h).parent()),
        )
    {
        profiles.extend(
            other_profiles(users, home)
                .iter()
                .map(|p| vars.for_profile(p)),
        );
    }
    let mut out = Vec::new();
    for r in rules {
        let var_sets: &[Vars] = match r.scope {
            Scope::AllUsers => &profiles,
            _ => &profiles[..1],
        };
        out.extend(detect_rule(r, guard, var_sets));
    }
    out
}

/// 1 ルール分。
pub fn detect_rule(rule: &Rule, guard: &Guard, var_sets: &[Vars]) -> Vec<Item> {
    let cutoff = cutoff_filetime(rule.min_age_hours);
    let via_handler = matches!(rule.method, Method::Handler(_));
    if let Method::Handler(h) = &rule.method
        && let Some(item) = special_handler(rule, h, var_sets)
    {
        return item;
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for vars in var_sets {
        for pat in &rule.paths {
            let named_ext = explicit_extension(pat);
            let Some(p) = vars.substitute(pat) else {
                continue;
            };
            for path in expand(&p) {
                let key = path.to_string_lossy().to_lowercase();
                if !seen.insert(key) {
                    continue;
                }
                let Some(m) = measure(&path, cutoff) else {
                    continue;
                };
                if m.files == 0 && m.alloc == 0 {
                    continue;
                }
                let mut alloc = m.alloc;
                let (denied, needs_check) = if via_handler {
                    (None, false)
                } else {
                    match guard.check(&path.to_string_lossy()) {
                        Verdict::Allow(g) => {
                            // 1 ファイルの割当は、ハンドルから取った実測値（圧縮・スパースでも正しい）
                            if !m.is_dir && m.files > 0 {
                                alloc = g.identity().alloc;
                            }
                            // ルールが拡張子まで名指ししている（thumbcache_*.db など）なら、
                            // その拡張子はルールの作者が確かめたものなので個別確認にしない（ADR-0010）
                            let named = named_ext.is_some_and(|e| {
                                path.extension()
                                    .is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case(e))
                            });
                            (None, g.needs_individual_check() && !named)
                        }
                        Verdict::Deny(r) => (Some(r), false),
                    }
                };
                let selected_by_default = rule.risk.selected_by_default()
                    && denied.is_none()
                    && !needs_check
                    && !via_handler;
                out.push(Item {
                    rule_id: rule.id.clone(),
                    path: NormalizedPath::new(&path.to_string_lossy())
                        .map_or_else(|_| path.display().to_string(), |n| n.as_str().to_owned()),
                    is_dir: m.is_dir,
                    size: m.size,
                    alloc,
                    files: m.files,
                    via_handler,
                    denied,
                    needs_individual_check: needs_check,
                    selected_by_default,
                    size_unknown: false,
                });
            }
        }
    }
    out
}

/// パターンの最後の要素が名指ししている拡張子（`thumbcache_*.db` → `db`）。
/// 拡張子にワイルドカードが入っているもの（`*.*`・`*.d?`）や拡張子の無いものは `None`。
fn explicit_extension(pattern: &str) -> Option<&str> {
    let last = pattern.rsplit(['\\', '/']).next()?;
    let (stem, ext) = last.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && !ext.contains(['*', '?'])).then_some(ext)
}

/// 通常の測り方ができない公式手段。`None` なら通常どおり測る。
fn special_handler(rule: &Rule, handler: &str, var_sets: &[Vars]) -> Option<Vec<Item>> {
    let first_path = || {
        var_sets
            .first()
            .and_then(|v| rule.paths.first().and_then(|p| v.substitute(p)))
            .unwrap_or_default()
    };
    let item = |path: String, size: u64, files: u64, unknown: bool| Item {
        rule_id: rule.id.clone(),
        path,
        is_dir: true,
        size,
        alloc: size,
        files,
        via_handler: true,
        denied: None,
        needs_individual_check: false,
        selected_by_default: false,
        size_unknown: unknown,
    };
    match handler {
        "recycle-bin" => {
            let (size, files) = recycle_bin_size();
            Some(if files > 0 {
                vec![item(first_path(), size, files, false)]
            } else {
                vec![]
            })
        }
        "dism-component-cleanup" => {
            let p = first_path();
            Some(if Path::new(&p).is_dir() {
                vec![item(p, 0, 0, true)]
            } else {
                vec![]
            })
        }
        _ => None,
    }
}

/// すべてのドライブのごみ箱の合計（SHQueryRecycleBinW）。
pub fn recycle_bin_size() -> (u64, u64) {
    use windows::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: info は cbSize を設定した SHQUERYRBINFO。パス None は全ドライブ。読み取りのみ。
    match unsafe { SHQueryRecycleBinW(None, &mut info) } {
        Ok(()) => (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64),
        Err(_) => (0, 0),
    }
}

struct Measure {
    is_dir: bool,
    size: u64,
    alloc: u64,
    files: u64,
}

/// 大きさを測る。フォルダは通常走査（リンクは辿らない）、`cutoff` より新しいファイルは数えない。
fn measure(path: &Path, cutoff: Option<i64>) -> Option<Measure> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() {
        use std::os::windows::fs::MetadataExt;
        let modified = meta.last_write_time() as i64;
        if cutoff.is_some_and(|c| modified > c) {
            return Some(Measure {
                is_dir: false,
                size: 0,
                alloc: 0,
                files: 0,
            });
        }
        return Some(Measure {
            is_dir: false,
            size: meta.len(),
            alloc: meta.len().div_ceil(4096) * 4096,
            files: 1,
        });
    }
    let np = NormalizedPath::new(path.to_str()?).ok()?;
    let scan = Scan::new(np);
    scan.run();
    let ix = scan.index().read().ok()?;
    let Some(cutoff) = cutoff else {
        let t = ix.totals();
        return Some(Measure {
            is_dir: true,
            size: t.size,
            alloc: t.alloc,
            files: u64::from(t.files),
        });
    };
    let (mut size, mut alloc, mut files) = (0, 0, 0);
    for id in 1..ix.len() as u32 {
        let f = ix.flags(id);
        if f & (flags::DIR | flags::HARDLINK_DUP) != 0 || ix.modified(id) > cutoff {
            continue;
        }
        let t = ix.totals_of(id);
        size += t.size;
        alloc += t.alloc;
        files += 1;
    }
    Some(Measure {
        is_dir: true,
        size,
        alloc,
        files,
    })
}

/// 「min_age_hours 時間より前」の FILETIME。0 なら制限なし。
fn cutoff_filetime(hours: u32) -> Option<i64> {
    if hours == 0 {
        return None;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let unix_100ns = now.as_nanos() as i64 / 100;
    Some(unix_100ns + 116_444_736_000_000_000 - i64::from(hours) * 3600 * 10_000_000)
}

/// カテゴリごとにまとめる（回収できる量の大きい順）。
pub fn summarize(rules: &[Rule], items: &[Item]) -> Vec<CategorySummary> {
    let mut map: std::collections::BTreeMap<String, CategorySummary> = Default::default();
    for r in rules {
        let c = map
            .entry(r.category.clone())
            .or_insert_with(|| CategorySummary {
                id: r.category.clone(),
                risk: r.risk,
                reclaimable: 0,
                items: 0,
                rules: 0,
            });
        c.rules += 1;
        c.risk = c.risk.max(r.risk);
        for it in items.iter().filter(|i| i.rule_id == r.id) {
            c.items += 1;
            if it.denied.is_none() {
                c.reclaimable += it.alloc;
            }
        }
    }
    let mut v: Vec<_> = map.into_values().filter(|c| c.items > 0).collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.reclaimable));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::parse_pack;
    use std::fs;
    use sweeper_guard::{ProtectKind, ProtectionSet};

    fn guard_protecting(p: &Path) -> Guard {
        Guard::new(ProtectionSet {
            default_dirs: vec![(
                NormalizedPath::new(p.to_str().unwrap()).unwrap(),
                ProtectKind::UserFolder,
            )],
            ..Default::default()
        })
    }

    #[test]
    fn detects_measures_and_applies_guard() {
        let d = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(d.path()).unwrap();
        let root = std::path::PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
        fs::create_dir_all(root.join("App").join("Cache")).unwrap();
        fs::write(root.join("App").join("Cache").join("a"), vec![0u8; 10_000]).unwrap();
        fs::create_dir_all(root.join("Keep").join("Cache")).unwrap();
        fs::write(root.join("Keep").join("Cache").join("b"), vec![0u8; 5_000]).unwrap();
        let toml = format!(
            r#"
[[rule]]
id = "t.cache"
category = "app-cache"
name = "テスト"
risk = "safe"
paths = ['{}\*\Cache']
method = "delete-contents"
regenerable = true
explain = "テスト用のキャッシュ。次回起動時に作り直される"
"#,
            root.display()
        );
        let rules = parse_pack("t", &toml).unwrap();
        let guard = guard_protecting(&root.join("Keep"));
        let items = detect_rule(&rules[0], &guard, &[Vars::current()]);
        assert_eq!(items.len(), 2);
        let app = items.iter().find(|i| i.path.contains(r"\App\")).unwrap();
        assert_eq!(app.size, 10_000);
        assert!(app.denied.is_none() && app.selected_by_default);
        let keep = items.iter().find(|i| i.path.contains(r"\Keep\")).unwrap();
        assert!(keep.denied.is_some() && !keep.selected_by_default);
        assert!(items.iter().all(|i| !i.size_unknown));
        let sum = summarize(&rules, &items);
        assert_eq!(sum.len(), 1);
        assert_eq!(sum[0].items, 2);
        assert!(sum[0].reclaimable >= 10_000 && sum[0].reclaimable < 15_000 + 8192);
    }

    #[test]
    fn explicit_extension_only_for_literal_extensions() {
        assert_eq!(
            explicit_extension(r"%LOCALAPPDATA%\Explorer\thumbcache_*.db"),
            Some("db")
        );
        assert_eq!(explicit_extension("a/b/x.log"), Some("log"));
        assert_eq!(explicit_extension(r"C:\x\*.*"), None);
        assert_eq!(explicit_extension(r"C:\x\*.d?"), None);
        assert_eq!(explicit_extension(r"C:\x\Cache"), None);
        assert_eq!(explicit_extension(r"C:\x\.db"), None);
    }

    #[test]
    fn rule_named_important_extension_is_selected_by_default() {
        // サムネイルのキャッシュ（thumbcache_*.db）は「大事な拡張子」の db だが、ルールが名指ししているので既定で選ぶ。
        // 同じフォルダの名指ししていない .db（ワイルドカードで拾ったもの）は 1 件ずつ確認のまま
        let d = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(d.path()).unwrap();
        let root = std::path::PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
        fs::write(root.join("thumbcache_96.db"), vec![0u8; 4096]).unwrap();
        fs::write(root.join("notes.db"), vec![0u8; 4096]).unwrap();
        let toml = format!(
            r#"
[[rule]]
id = "t.thumb"
category = "thumbnails"
name = "テスト"
risk = "safe"
paths = ['{0}\thumbcache_*.db']
method = "delete-dir"
regenerable = true
explain = "テスト用。作り直される"

[[rule]]
id = "t.any"
category = "thumbnails"
name = "テスト2"
risk = "safe"
paths = ['{0}\*']
method = "delete-dir"
regenerable = true
explain = "テスト用。作り直される"
"#,
            root.display()
        );
        let rules = parse_pack("t", &toml).unwrap();
        let guard = Guard::new(ProtectionSet::default());
        let thumb = detect_rule(&rules[0], &guard, &[Vars::current()]);
        assert_eq!(thumb.len(), 1);
        assert!(!thumb[0].needs_individual_check && thumb[0].selected_by_default);
        let any = detect_rule(&rules[1], &guard, &[Vars::current()]);
        let notes = any.iter().find(|i| i.path.ends_with("notes.db")).unwrap();
        assert!(notes.needs_individual_check && !notes.selected_by_default);
        let t2 = any
            .iter()
            .find(|i| i.path.ends_with("thumbcache_96.db"))
            .unwrap();
        assert!(
            t2.needs_individual_check,
            "名指ししていないルールでは個別確認"
        );
    }

    #[test]
    fn recycle_bin_query_succeeds() {
        // 中身は環境次第。呼び出しが失敗しないことだけ確認（読み取りのみ）
        let _ = recycle_bin_size();
    }

    #[test]
    fn min_age_excludes_recent_files() {
        let d = tempfile::tempdir().unwrap();
        let root = std::path::PathBuf::from(
            fs::canonicalize(d.path())
                .unwrap()
                .to_str()
                .unwrap()
                .trim_start_matches(r"\\?\"),
        );
        let old = fs::File::create(root.join("old.tmp")).unwrap();
        old.set_len(4000).unwrap();
        old.set_modified(SystemTime::now() - std::time::Duration::from_secs(3 * 86400))
            .unwrap();
        fs::write(root.join("new.tmp"), vec![0u8; 9000]).unwrap();
        let m = measure(&root, cutoff_filetime(24)).unwrap();
        assert_eq!((m.files, m.size), (1, 4000));
        let all = measure(&root, None).unwrap();
        assert_eq!(all.files, 2);
    }
}
