// 表示用の整形。サイズは Windows と揃えて 1024 単位（sweeper-core::size と同じ規則）。

const UNITS = ["KB", "MB", "GB", "TB", "PB"] as const;

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} バイト`;
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  if (value < 10) {
    const rounded = Math.round(value * 10) / 10;
    if (rounded < 10) return `${rounded.toFixed(1)} ${UNITS[unit]}`;
  }
  return `${Math.round(value)} ${UNITS[unit]}`;
}

export function formatCount(n: number): string {
  return n.toLocaleString("ja-JP");
}

export function formatDate(unixMs: number | null | undefined): string {
  if (unixMs == null) return "—";
  const d = new Date(unixMs);
  const pad = (x: number) => String(x).padStart(2, "0");
  return `${d.getFullYear()}/${pad(d.getMonth() + 1)}/${pad(d.getDate())}`;
}

export function formatDuration(ms: number): string {
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)} 秒`;
  const m = Math.floor(s / 60);
  return `${m} 分 ${Math.round(s - m * 60)} 秒`;
}

export function percent(part: number, whole: number): number {
  return whole > 0 ? Math.min(100, (part / whole) * 100) : 0;
}
