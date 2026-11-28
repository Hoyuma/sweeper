import { describe, expect, it } from "vitest";
import { formatBytes, formatDate, formatDuration, percent } from "./format";

describe("formatBytes（Rust の format_bytes と同じ規則）", () => {
  it.each([
    [0, "0 バイト"],
    [1023, "1023 バイト"],
    [1024, "1.0 KB"],
    [1536, "1.5 KB"],
    [10 * 1024, "10 KB"],
    [10199, "10 KB"],
    [1024 ** 2, "1.0 MB"],
    [2.5 * 1024 ** 3, "2.5 GB"],
    [3 * 1024 ** 4, "3.0 TB"],
  ])("%d → %s", (n, s) => {
    expect(formatBytes(n)).toBe(s);
  });
});

describe("その他の整形", () => {
  it("日付と時間と割合", () => {
    expect(formatDate(null)).toBe("—");
    expect(formatDate(new Date(2026, 10, 3).getTime())).toBe("2026/11/03");
    expect(formatDuration(1500)).toBe("1.5 秒");
    expect(formatDuration(125_000)).toBe("2 分 5 秒");
    expect(percent(1, 4)).toBe(25);
    expect(percent(1, 0)).toBe(0);
  });
});
