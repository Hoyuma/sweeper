//! 保護設定とカテゴリ検出の command（P2。まだ何も消さない）。

use std::sync::RwLock;

use serde::Serialize;
use sweeper_core::Risk;
use sweeper_guard::{Discovered, Guard, GuardSettings};
use sweeper_rules::{
    CategorySummary, DetectOptions, Item, Method, Rule, detect_all, load_rules, summarize,
};
use tauri::State;

use crate::AppState;
use crate::error::CommandError;
use crate::settings::{self, Settings};

/// 保護ガードと、最後の検出結果。
pub struct GuardState {
    pub guard: RwLock<Guard>,
    pub discovered: RwLock<Vec<Discovered>>,
    pub last: RwLock<Option<Detection>>,
}

/// 検出結果（P3 で片付けリストに入れるときに ID で参照する）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detection {
    pub id: u32,
    pub categories: Vec<CategorySummary>,
    pub rules: Vec<RuleInfo>,
    pub items: Vec<Item>,
    pub warnings: Vec<String>,
}

/// 画面に出すルールの情報。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleInfo {
    pub id: String,
    pub category: String,
    pub name: String,
    pub group: Option<String>,
    pub risk: Risk,
    pub explain: String,
    pub requires_closed: Vec<String>,
    /// "deleteContents" | "deleteDir" | "quarantine" | "handler"
    pub method: &'static str,
    pub handler: Option<String>,
    pub reboot_ok: bool,
}

impl From<&Rule> for RuleInfo {
    fn from(r: &Rule) -> Self {
        let (method, handler) = match &r.method {
            Method::DeleteContents => ("deleteContents", None),
            Method::DeleteDir => ("deleteDir", None),
            Method::Quarantine => ("quarantine", None),
            Method::Handler(h) => ("handler", Some(h.clone())),
        };
        Self {
            id: r.id.clone(),
            category: r.category.clone(),
            name: r.name.clone(),
            group: r.group.clone(),
            risk: r.risk,
            explain: r.explain.clone(),
            requires_closed: r.requires_closed.clone(),
            method,
            handler,
            reboot_ok: r.reboot_ok,
        }
    }
}

pub fn guard_settings(app: &AppState, s: &Settings) -> GuardSettings {
    GuardSettings {
        work_folders: s.work_folders.clone(),
        unprotected: s.unprotected.clone(),
        data_dir: Some(app.data_dir.clone()),
    }
}

impl GuardState {
    pub fn new(app_settings: GuardSettings) -> Self {
        let (guard, found) = Guard::from_environment(&app_settings);
        Self {
            guard: RwLock::new(guard),
            discovered: RwLock::new(found),
            last: RwLock::new(None),
        }
    }

    pub fn rebuild(&self, s: GuardSettings) {
        let (guard, found) = Guard::from_environment(&s);
        *self.guard.write().expect("ロック") = guard;
        *self.discovered.write().expect("ロック") = found;
        // 保護が変わったので古い検出結果は捨てる
        *self.last.write().expect("ロック") = None;
    }
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings.read().expect("ロック").clone()
}

#[tauri::command]
pub fn save_settings(
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, CommandError> {
    let s = settings.sanitized();
    settings::save(&state.data_dir, &s).map_err(|e| CommandError::Internal(e.to_string()))?;
    let old = std::mem::replace(&mut *state.settings.write().expect("ロック"), s.clone());
    // 保護が変わったときだけガードを作り直す（作り直すと検出結果も捨てるので、
    // 重複の許可フォルダや動作の設定だけの変更では片付けリストの項目を無効にしない）
    if old.work_folders != s.work_folders || old.unprotected != s.unprotected {
        state.guards.rebuild(guard_settings(&state, &s));
    }
    Ok(s)
}

#[tauri::command]
pub fn get_protections(state: State<'_, AppState>) -> Vec<Discovered> {
    state.guards.discovered.read().expect("ロック").clone()
}

/// 保護に当たるかを字句で判定する（ウィザード・設定画面の確認用）。
#[tauri::command]
pub fn check_protection(
    state: State<'_, AppState>,
    path: String,
) -> Result<Option<String>, CommandError> {
    let p = sweeper_core::NormalizedPath::new(&path)
        .map_err(|e| CommandError::InvalidInput(e.to_string()))?;
    let g = state.guards.guard.read().expect("ロック");
    Ok(g.check_lexical(&p).err().map(|r| r.to_string()))
}

/// カテゴリを検出する（重いので別スレッド）。
#[tauri::command(async)]
pub fn detect_categories(state: State<'_, AppState>) -> Detection {
    let s = state.settings.read().expect("ロック").clone();
    let user_rules =
        sweeper_core::env::known_folder(&windows::Win32::UI::Shell::FOLDERID_RoamingAppData)
            .ok()
            .map(|p| p.join("Sweeper").join("rules"));
    let (rules, warnings) = load_rules(user_rules.as_deref());
    let guard = state.guards.guard.read().expect("ロック").clone();
    let items = detect_all(
        &rules,
        &guard,
        &DetectOptions {
            include_other_users: s.include_other_users
                && state.mode == sweeper_core::env::RunMode::Elevated,
        },
    );
    let categories = summarize(&rules, &items);
    let mut last = state.guards.last.write().expect("ロック");
    let id = last.as_ref().map_or(1, |d| d.id + 1);
    let d = Detection {
        id,
        categories,
        rules: rules.iter().map(RuleInfo::from).collect(),
        items,
        warnings,
    };
    *last = Some(d.clone());
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_info_maps_methods() {
        let rules = sweeper_rules::builtin_rules();
        let infos: Vec<RuleInfo> = rules.iter().map(RuleInfo::from).collect();
        let t = infos.iter().find(|r| r.id == "temp.user").unwrap();
        assert_eq!(t.method, "deleteContents");
        let w = infos.iter().find(|r| r.id == "win.update-cleanup").unwrap();
        assert_eq!(
            (w.method, w.handler.as_deref()),
            ("handler", Some("Update Cleanup"))
        );
        let json = serde_json::to_value(t).unwrap();
        assert_eq!(json["risk"], "safe");
        assert!(json["requiresClosed"].is_array());
    }
}
