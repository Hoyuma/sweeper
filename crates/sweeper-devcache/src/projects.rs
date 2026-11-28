//! プロジェクトの再生成物を探す（インデックスを辿るだけ。ファイルシステムには触れない）。

use serde::Serialize;
use sweeper_core::Risk;
use sweeper_index::{Index, NodeId, ROOT, filetime_to_unix_ms, flags};

/// 再生成物の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DevKind {
    /// node_modules（package.json の隣）
    NodeModules,
    /// Rust の target（Cargo.toml の隣）
    RustTarget,
    /// .NET の bin / obj（*.csproj などの隣）
    DotnetBuild,
    /// Visual Studio の .vs（*.sln の隣）
    VsCache,
    /// Python の仮想環境（pyvenv.cfg を含む）
    PythonVenv,
    /// Unity の Library（Assets と ProjectSettings の隣）
    UnityLibrary,
}

impl DevKind {
    /// 仮想環境と Unity の Library は作り直しに時間がかかり、手で入れたものもありうるので要確認。
    pub fn risk(self) -> Risk {
        match self {
            DevKind::PythonVenv | DevKind::UnityLibrary => Risk::Review,
            _ => Risk::Safe,
        }
    }

    pub fn explain(self) -> &'static str {
        match self {
            DevKind::NodeModules => "npm install（pnpm install など）で作り直せる依存パッケージ",
            DevKind::RustTarget => {
                "cargo build で作り直せるビルド結果。次回のビルドは最初から行うので時間がかかる"
            }
            DevKind::DotnetBuild => "ビルドで作り直せる .NET のビルド結果",
            DevKind::VsCache => {
                "Visual Studio が作り直すキャッシュ（IntelliSense など）。開いたときに少し待つ"
            }
            DevKind::PythonVenv => {
                "pip install で作り直せる仮想環境。入れたパッケージの一覧（requirements.txt など）が無いと元に戻せない"
            }
            DevKind::UnityLibrary => {
                "Unity が作り直す読み込み済みアセット。次に開くとき再インポートに長い時間がかかる"
            }
        }
    }
}

/// 見つけた再生成物 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevProject {
    /// 消す対象（node_modules などのフォルダ）
    pub path: String,
    pub project_dir: String,
    pub project_name: String,
    pub kind: DevKind,
    pub risk: Risk,
    /// プロジェクトの最終更新（再生成物以外の直下の項目で最も新しいもの、UNIX ミリ秒）
    pub last_modified: Option<i64>,
    pub alloc: u64,
    pub explain: &'static str,
}

const CACHE_NAMES: &[&str] = &[
    "node_modules",
    "target",
    "bin",
    "obj",
    ".vs",
    ".venv",
    "venv",
    "env",
    "library",
];

/// インデックス全体から探す。見つけた再生成物の中には入らない（入れ子の node_modules は数えない）。
pub fn find_projects(ix: &Index) -> Vec<DevProject> {
    let mut out = Vec::new();
    let mut stack: Vec<NodeId> = vec![ROOT];
    while let Some(dir) = stack.pop() {
        let children: Vec<NodeId> = ix.children(dir).collect();
        let names: Vec<String> = children
            .iter()
            .map(|&c| ix.name(c).to_lowercase())
            .collect();
        for (i, &c) in children.iter().enumerate() {
            let f = ix.flags(c);
            if f & flags::DIR == 0 || f & flags::LINK != 0 {
                continue;
            }
            let name = names[i].as_str();
            if let Some(kind) = classify(ix, c, name, &names) {
                out.push(make(ix, dir, c, kind, &children));
            } else if !CACHE_NAMES.contains(&name) && !name.starts_with('.') || name == ".config" {
                stack.push(c);
            }
        }
    }
    out.sort_by(|a, b| {
        a.last_modified
            .cmp(&b.last_modified)
            .then_with(|| b.alloc.cmp(&a.alloc))
    });
    out
}

fn classify(ix: &Index, node: NodeId, name: &str, siblings: &[String]) -> Option<DevKind> {
    let has = |n: &str| siblings.iter().any(|s| s == n);
    let has_ext = |e: &str| siblings.iter().any(|s| s.ends_with(e));
    match name {
        "node_modules" if has("package.json") => Some(DevKind::NodeModules),
        "target" if has("cargo.toml") => Some(DevKind::RustTarget),
        "bin" | "obj" if has_ext(".csproj") || has_ext(".fsproj") || has_ext(".vbproj") => {
            Some(DevKind::DotnetBuild)
        }
        ".vs" if has_ext(".sln") => Some(DevKind::VsCache),
        ".venv" | "venv" | "env"
            if ix
                .children(node)
                .any(|c| ix.name(c).eq_ignore_ascii_case("pyvenv.cfg")) =>
        {
            Some(DevKind::PythonVenv)
        }
        "library" if has("assets") && has("projectsettings") => Some(DevKind::UnityLibrary),
        _ => None,
    }
}

fn make(
    ix: &Index,
    project: NodeId,
    cache: NodeId,
    kind: DevKind,
    siblings: &[NodeId],
) -> DevProject {
    // プロジェクトの最終更新：再生成物以外の直下の項目の更新日時（フォルダは配下の更新で変わるので目安）
    let last = siblings
        .iter()
        .filter(|&&s| s != cache && !CACHE_NAMES.contains(&ix.name(s).to_lowercase().as_str()))
        .map(|&s| ix.modified(s))
        .max()
        .and_then(filetime_to_unix_ms);
    let project_path = ix.path(project);
    DevProject {
        path: ix.path(cache).as_str().to_owned(),
        project_dir: project_path.as_str().to_owned(),
        project_name: project_path
            .file_name()
            .unwrap_or(project_path.as_str())
            .to_owned(),
        kind,
        risk: kind.risk(),
        last_modified: last,
        alloc: ix.totals_of(cache).alloc,
        explain: kind.explain(),
    }
}

/// 初期選択するか：安全で、最終更新が `days` 日以上前（PLAN.md「30日以上前のプロジェクトだけ初期選択」）。
pub fn preselect(p: &DevProject, now_ms: i64, days: i64) -> bool {
    p.risk == Risk::Safe
        && p.last_modified
            .is_some_and(|m| now_ms - m >= days * 86_400_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sweeper_core::NormalizedPath;
    use sweeper_index::Entry;

    const DAY_100NS: i64 = 864_000_000_000;
    const UNIX_EPOCH_FT: i64 = 116_444_736_000_000_000;

    fn add(ix: &mut Index, p: NodeId, name: &str, dir: bool, size: u64, days_ago: i64) -> NodeId {
        let now_ft = UNIX_EPOCH_FT + 1_800_000_000 * 10_000_000; // 2027 年ごろの固定時刻
        ix.add(
            p,
            &Entry {
                name,
                flags: if dir { flags::DIR } else { 0 },
                size,
                alloc: size,
                modified: now_ft - days_ago * DAY_100NS,
                frn: 0,
            },
        )
    }

    #[test]
    fn finds_caches_next_to_markers_and_skips_nested() {
        let mut ix = Index::new(NormalizedPath::new(r"C:\dev").unwrap());
        let web = add(&mut ix, ROOT, "web", true, 0, 0);
        add(&mut ix, web, "package.json", false, 1, 60);
        let nm = add(&mut ix, web, "node_modules", true, 0, 1);
        let pkg = add(&mut ix, nm, "pkg", true, 0, 1);
        add(&mut ix, pkg, "package.json", false, 10, 1);
        let nested = add(&mut ix, pkg, "node_modules", true, 0, 1);
        add(&mut ix, nested, "x.js", false, 500, 1);

        let rs = add(&mut ix, ROOT, "tool", true, 0, 0);
        add(&mut ix, rs, "Cargo.toml", false, 1, 2);
        let t = add(&mut ix, rs, "target", true, 0, 0);
        add(&mut ix, t, "app.exe", false, 9000, 0);

        let py = add(&mut ix, ROOT, "ml", true, 0, 0);
        let venv = add(&mut ix, py, ".venv", true, 0, 5);
        add(&mut ix, venv, "pyvenv.cfg", false, 1, 5);

        // マーカーの無い target・bin は対象外
        let other = add(&mut ix, ROOT, "photos", true, 0, 0);
        add(&mut ix, other, "target", true, 0, 0);
        add(&mut ix, other, "bin", true, 0, 0);

        let got = find_projects(&ix);
        let kinds: Vec<_> = got
            .iter()
            .map(|p| (p.project_name.as_str(), p.kind))
            .collect();
        assert_eq!(got.len(), 3, "{kinds:?}");
        let node = got.iter().find(|p| p.kind == DevKind::NodeModules).unwrap();
        assert_eq!(node.path, r"C:\dev\web\node_modules");
        assert_eq!(
            node.alloc, 510,
            "入れ子も含めた合計（入れ子を別項目にしない）"
        );
        let rust = got.iter().find(|p| p.kind == DevKind::RustTarget).unwrap();
        assert_eq!(rust.risk, Risk::Safe);
        let venv = got.iter().find(|p| p.kind == DevKind::PythonVenv).unwrap();
        assert_eq!(venv.risk, Risk::Review);

        let now = (1_800_000_000) * 1000;
        assert!(
            preselect(node, now, 30),
            "60 日触っていないプロジェクトは初期選択"
        );
        assert!(
            !preselect(rust, now, 30),
            "最近触ったプロジェクトは選ばない"
        );
        assert!(!preselect(venv, now, 30), "要確認は選ばない");
    }
}
