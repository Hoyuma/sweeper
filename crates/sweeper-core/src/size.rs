//! サイズ表記。Windows のエクスプローラーと揃えて 1024 単位・"KB/MB/GB/TB" 表記にする。

const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];

/// バイト数を人が読む表記にする（例：`1536` → `"1.5 KB"`）。
///
/// - 1024 未満は `"N バイト"`
/// - 1024 以上は有効数字 3 桁程度（10 未満は小数 1 桁、それ以上は整数）
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} バイト");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        // 9.96 を "10.0" ではなく "10" と出すため、丸めた後で判定する
        let rounded = (value * 10.0).round() / 10.0;
        if rounded < 10.0 {
            return format!("{rounded:.1} {}", UNITS[unit]);
        }
    }
    format!("{:.0} {}", value.round(), UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_in_1024_units() {
        assert_eq!(format_bytes(0), "0 バイト");
        assert_eq!(format_bytes(1023), "1023 バイト");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(10 * 1024), "10 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024 / 2), "2.5 GB");
        assert_eq!(format_bytes(3 * 1024u64.pow(4)), "3.0 TB");
    }

    #[test]
    fn rounding_boundary_does_not_print_ten_point_zero() {
        // 9.96 KB → "10 KB"
        assert_eq!(format_bytes(10199), "10 KB");
    }

    #[test]
    fn huge_values_stay_in_largest_unit() {
        assert!(format_bytes(u64::MAX).ends_with(" PB"));
    }
}
