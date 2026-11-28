use serde::{Deserialize, Serialize};

/// 削除候補のリスク区分（PLAN.md「リスク別の既定動作」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    /// 再生成されるキャッシュ類。既定で選択し、即削除できる。
    Safe,
    /// 要確認。既定で選択せず、隔離する。
    Review,
    /// システム。公式手段のみ・実行前に復元ポイント。
    System,
}

impl Risk {
    /// 既定で片付けリストに選択してよいか。
    pub fn selected_by_default(self) -> bool {
        matches!(self, Risk::Safe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_uses_rule_pack_names() {
        assert_eq!(serde_json::to_string(&Risk::Safe).unwrap(), "\"safe\"");
        assert_eq!(serde_json::to_string(&Risk::Review).unwrap(), "\"review\"");
        let r: Risk = serde_json::from_str("\"system\"").unwrap();
        assert_eq!(r, Risk::System);
    }

    #[test]
    fn only_safe_is_selected_by_default() {
        assert!(Risk::Safe.selected_by_default());
        assert!(!Risk::Review.selected_by_default());
        assert!(!Risk::System.selected_by_default());
    }
}
