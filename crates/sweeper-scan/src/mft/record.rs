//! MFT の FILE レコードの解析（純粋関数。ディスクには触れない）。
//!
//! 参照：NTFS のオンディスク形式（FILE レコードヘッダ、属性ヘッダ、更新シーケンス配列）。
//! 壊れた・想定外のレコードは `None` を返して読み飛ばし、パニックしない。

/// レコード 1 件から取り出した情報。拡張レコードの場合 `base` が基本レコード番号を指す。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordPart {
    /// 自分のレコード番号
    pub number: u64,
    /// 基本レコードの番号（自分が基本レコードなら `number` と同じ）
    pub base: u64,
    /// シーケンス番号（ファイル参照番号の上位 16 ビット）
    pub sequence: u16,
    pub is_dir: bool,
    /// $STANDARD_INFORMATION（基本レコードにだけある）
    pub std_info: Option<StdInfo>,
    /// 名前のない $DATA の（論理サイズ, 割当サイズ）。最初のエクステント（VCN 0）だけが持つ
    pub data: Option<(u64, u64)>,
    /// 名前付き $DATA（代替データストリーム）の合計（論理, 割当）
    pub ads: (u64, u64),
    /// $INDEX_ALLOCATION の割当（ディレクトリの索引）
    pub index_alloc: u64,
    /// $REPARSE_POINT のタグ（非常駐で読めない場合は 0）
    pub reparse_tag: Option<u32>,
    /// $FILE_NAME（DOS 名だけのものは除く）：（親レコード番号, 名前）
    pub names: Vec<(u64, String)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StdInfo {
    /// FILETIME
    pub modified: i64,
    pub attributes: u32,
}

const ATTR_STANDARD_INFORMATION: u32 = 0x10;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_INDEX_ALLOCATION: u32 = 0xA0;
const ATTR_REPARSE_POINT: u32 = 0xC0;
const ATTR_END: u32 = 0xFFFF_FFFF;

const FLAG_IN_USE: u16 = 0x01;
const FLAG_DIRECTORY: u16 = 0x02;

const ATTR_FLAG_COMPRESSED: u16 = 0x0001;
const ATTR_FLAG_SPARSE: u16 = 0x8000;

const NAMESPACE_DOS: u8 = 2;

/// レコード参照（下位 48 ビットがレコード番号）。
pub fn ref_number(r: u64) -> u64 {
    r & 0x0000_FFFF_FFFF_FFFF
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// 更新シーケンス配列でセクタ末尾の 2 バイトを元に戻す。整合しなければ false。
pub fn apply_fixups(rec: &mut [u8]) -> bool {
    const STRIDE: usize = 512;
    let (Some(usa_ofs), Some(usa_count)) = (u16_at(rec, 4), u16_at(rec, 6)) else {
        return false;
    };
    let (usa_ofs, usa_count) = (usa_ofs as usize, usa_count as usize);
    if usa_count == 0 || usa_ofs + usa_count * 2 > rec.len() || (usa_count - 1) * STRIDE > rec.len()
    {
        return false;
    }
    let usn = [rec[usa_ofs], rec[usa_ofs + 1]];
    for i in 1..usa_count {
        let end = i * STRIDE;
        if rec[end - 2..end] != usn {
            return false;
        }
        let fix = usa_ofs + i * 2;
        rec[end - 2] = rec[fix];
        rec[end - 1] = rec[fix + 1];
    }
    true
}

/// フィックスアップ適用済みのレコードを解析する。未使用・壊れたレコードは `None`。
pub fn parse_record(rec: &[u8], number: u64) -> Option<RecordPart> {
    if rec.get(0..4)? != b"FILE" {
        return None;
    }
    let flags = u16_at(rec, 0x16)?;
    if flags & FLAG_IN_USE == 0 {
        return None;
    }
    let used = (u32_at(rec, 0x18)? as usize).min(rec.len());
    let base_ref = ref_number(u64_at(rec, 0x20)?);
    let mut part = RecordPart {
        number,
        base: if base_ref == 0 { number } else { base_ref },
        sequence: u16_at(rec, 0x10)?,
        is_dir: flags & FLAG_DIRECTORY != 0,
        ..Default::default()
    };

    let mut off = u16_at(rec, 0x14)? as usize;
    let mut dos_only: Vec<(u64, String)> = Vec::new();
    while off + 16 <= used {
        let ty = u32_at(rec, off)?;
        if ty == ATTR_END {
            break;
        }
        let len = u32_at(rec, off + 4)? as usize;
        if len < 16 || off + len > used {
            break;
        }
        let a = &rec[off..off + len];
        let non_resident = a[8] != 0;
        let name_len = a[9] as usize;
        let aflags = u16_at(a, 0x0C)?;

        if non_resident {
            let lowest_vcn = u64_at(a, 0x10)?;
            let alloc = u64_at(a, 0x28)?;
            let size = u64_at(a, 0x30)?;
            // 圧縮・スパースは「実際に割り当てた量」が 0x40 にある
            let real_alloc =
                if aflags & (ATTR_FLAG_COMPRESSED | ATTR_FLAG_SPARSE) != 0 && len >= 0x48 {
                    u64_at(a, 0x40)?
                } else {
                    unflagged_sparse_alloc(a, lowest_vcn, alloc).unwrap_or(alloc)
                };
            match ty {
                ATTR_DATA if lowest_vcn == 0 => {
                    if name_len == 0 {
                        part.data = Some((size, real_alloc));
                    } else {
                        part.ads.0 += size;
                        part.ads.1 += real_alloc;
                    }
                }
                ATTR_INDEX_ALLOCATION if lowest_vcn == 0 => part.index_alloc += real_alloc,
                ATTR_REPARSE_POINT => part.reparse_tag = Some(0),
                _ => {}
            }
        } else {
            let vlen = u32_at(a, 0x10)? as usize;
            let voff = u16_at(a, 0x14)? as usize;
            let v = a.get(voff..voff + vlen)?;
            match ty {
                ATTR_STANDARD_INFORMATION if v.len() >= 0x24 => {
                    part.std_info = Some(StdInfo {
                        modified: u64_at(v, 0x08)? as i64,
                        attributes: u32_at(v, 0x20)?,
                    });
                }
                ATTR_FILE_NAME if v.len() >= 0x42 => {
                    let parent = ref_number(u64_at(v, 0)?);
                    let n = v[0x40] as usize;
                    let ns = v[0x41];
                    let units: Vec<u16> = v
                        .get(0x42..0x42 + n * 2)?
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect();
                    let name = String::from_utf16_lossy(&units);
                    if ns == NAMESPACE_DOS {
                        dos_only.push((parent, name));
                    } else {
                        part.names.push((parent, name));
                    }
                }
                ATTR_DATA => {
                    // 常駐データは MFT の中にあるので割当 0
                    if name_len == 0 {
                        part.data = Some((vlen as u64, 0));
                    } else {
                        part.ads.0 += vlen as u64;
                    }
                }
                ATTR_REPARSE_POINT => part.reparse_tag = Some(u32_at(v, 0).unwrap_or(0)),
                _ => {}
            }
        }
        off += len;
    }
    // Win32 名が無いのに DOS 名だけある（通常ありえない）なら DOS 名を使う
    if part.names.is_empty() {
        part.names = dos_only;
    }
    Some(part)
}

/// スパースフラグが無いのに穴（LCN なしのラン）を含む属性の、実際の割当量を求める。
///
/// 代表例は `$BadClus:$Bad`。論理サイズ・割当サイズはボリューム全体と同じだが、
/// 中身はほぼ全部が穴で、不良クラスタだけが実際に割り当てられている。
/// 0x28 の割当サイズをそのまま使うとボリューム容量ぶんを二重計上してしまう。
///
/// レコードにはクラスタサイズが無いので、1 つの範囲で属性全体を表している
/// （lowest_vcn = 0 かつ highest_vcn + 1 = ランの合計クラスタ数）ときだけ
/// 割当サイズ ÷ 合計クラスタ数 でクラスタサイズを求める。それ以外は `None`。
fn unflagged_sparse_alloc(a: &[u8], lowest_vcn: u64, alloc: u64) -> Option<u64> {
    if lowest_vcn != 0 {
        return None;
    }
    let highest_vcn = u64_at(a, 0x18)?;
    let runs_off = u16_at(a, 0x20)? as usize;
    let runs = parse_runs(a.get(runs_off..)?)?;
    let total: u64 = runs.iter().map(|r| r.1).sum();
    let holes: u64 = runs.iter().filter(|r| r.0.is_none()).map(|r| r.1).sum();
    if holes == 0
        || total == 0
        || highest_vcn.checked_add(1)? != total
        || !alloc.is_multiple_of(total)
    {
        return None;
    }
    let cluster = alloc / total;
    if !cluster.is_power_of_two() || cluster < 512 {
        return None;
    }
    Some((total - holes) * cluster)
}

/// データランを（LCN, クラスタ数）の列にする。スパース（LCN なし）は `None`。
pub fn parse_runs(runs: &[u8]) -> Option<Vec<(Option<i64>, u64)>> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut lcn: i64 = 0;
    while i < runs.len() {
        let h = runs[i];
        if h == 0 {
            break;
        }
        let len_size = (h & 0x0F) as usize;
        let off_size = (h >> 4) as usize;
        i += 1;
        if len_size == 0 || len_size > 8 || off_size > 8 || i + len_size + off_size > runs.len() {
            return None;
        }
        let mut len = 0u64;
        for k in 0..len_size {
            len |= u64::from(runs[i + k]) << (8 * k);
        }
        i += len_size;
        if off_size == 0 {
            out.push((None, len));
            continue;
        }
        let mut delta = 0i64;
        for k in 0..off_size {
            delta |= i64::from(runs[i + k]) << (8 * k);
        }
        // 符号拡張
        let shift = 64 - 8 * off_size as u32;
        delta = (delta << shift) >> shift;
        i += off_size;
        lcn += delta;
        out.push((Some(lcn), len));
    }
    Some(out)
}

/// レコード 0（$MFT 自身）の名前のない $DATA のデータランを取り出す。
pub fn mft_data_runs(rec: &[u8]) -> Option<Vec<(Option<i64>, u64)>> {
    let used = (u32_at(rec, 0x18)? as usize).min(rec.len());
    let mut off = u16_at(rec, 0x14)? as usize;
    while off + 16 <= used {
        let ty = u32_at(rec, off)?;
        if ty == ATTR_END {
            break;
        }
        let len = u32_at(rec, off + 4)? as usize;
        if len < 16 || off + len > used {
            break;
        }
        let a = &rec[off..off + len];
        if ty == ATTR_DATA && a[8] != 0 && a[9] == 0 {
            let runs_off = u16_at(a, 0x20)? as usize;
            return parse_runs(a.get(runs_off..)?);
        }
        off += len;
    }
    None
}

#[cfg(test)]
pub(crate) mod build {
    //! テスト用に FILE レコードを組み立てる。

    pub struct RecBuilder {
        pub buf: Vec<u8>,
        off: usize,
    }

    impl RecBuilder {
        pub fn new(size: usize, flags: u16, base: u64) -> Self {
            let mut buf = vec![0u8; size];
            buf[0..4].copy_from_slice(b"FILE");
            // 更新シーケンス配列：オフセット 0x30、要素数 = セクタ数 + 1
            let count = (size / 512 + 1) as u16;
            buf[4..6].copy_from_slice(&0x30u16.to_le_bytes());
            buf[6..8].copy_from_slice(&count.to_le_bytes());
            buf[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
            buf[0x1C..0x20].copy_from_slice(&(size as u32).to_le_bytes());
            buf[0x20..0x28].copy_from_slice(&base.to_le_bytes());
            let first = 0x30 + count as usize * 2;
            let first = first.div_ceil(8) * 8;
            buf[0x14..0x16].copy_from_slice(&(first as u16).to_le_bytes());
            Self { buf, off: first }
        }

        fn push_attr(&mut self, ty: u32, body: &[u8]) {
            let len = body.len().div_ceil(8) * 8;
            let o = self.off;
            self.buf[o..o + body.len()].copy_from_slice(body);
            self.buf[o..o + 4].copy_from_slice(&ty.to_le_bytes());
            self.buf[o + 4..o + 8].copy_from_slice(&(len as u32).to_le_bytes());
            self.off += len;
        }

        pub fn resident(&mut self, ty: u32, name: &str, value: &[u8]) -> &mut Self {
            let name16: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let name_off = 0x18usize;
            let voff = (name_off + name16.len()).div_ceil(8) * 8;
            let mut body = vec![0u8; voff + value.len()];
            body[9] = (name16.len() / 2) as u8;
            body[0x0A..0x0C].copy_from_slice(&(name_off as u16).to_le_bytes());
            body[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
            body[0x14..0x16].copy_from_slice(&(voff as u16).to_le_bytes());
            body[name_off..name_off + name16.len()].copy_from_slice(&name16);
            body[voff..].copy_from_slice(value);
            self.push_attr(ty, &body);
            self
        }

        #[allow(clippy::too_many_arguments)]
        pub fn non_resident(
            &mut self,
            ty: u32,
            name: &str,
            lowest_vcn: u64,
            alloc: u64,
            size: u64,
            flags: u16,
            compressed: Option<u64>,
            runs: &[u8],
        ) -> &mut Self {
            let name16: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let hdr = if compressed.is_some() { 0x48 } else { 0x40 };
            let name_off = hdr;
            let runs_off = (name_off + name16.len()).div_ceil(8) * 8;
            let mut body = vec![0u8; runs_off + runs.len() + 1];
            body[8] = 1;
            body[9] = (name16.len() / 2) as u8;
            body[0x0A..0x0C].copy_from_slice(&(name_off as u16).to_le_bytes());
            body[0x0C..0x0E].copy_from_slice(&flags.to_le_bytes());
            body[0x10..0x18].copy_from_slice(&lowest_vcn.to_le_bytes());
            // highest_vcn はランの合計から求める（実ディスクと同じ形にする）
            let clusters: u64 = super::parse_runs(runs)
                .map(|v| v.iter().map(|r| r.1).sum())
                .unwrap_or(0);
            let highest = (lowest_vcn + clusters).saturating_sub(1);
            body[0x18..0x20].copy_from_slice(&highest.to_le_bytes());
            body[0x20..0x22].copy_from_slice(&(runs_off as u16).to_le_bytes());
            body[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
            body[0x30..0x38].copy_from_slice(&size.to_le_bytes());
            body[0x38..0x40].copy_from_slice(&size.to_le_bytes());
            if let Some(c) = compressed {
                body[0x40..0x48].copy_from_slice(&c.to_le_bytes());
            }
            body[name_off..name_off + name16.len()].copy_from_slice(&name16);
            body[runs_off..runs_off + runs.len()].copy_from_slice(runs);
            self.push_attr(ty, &body);
            self
        }

        pub fn std_info(&mut self, modified: i64, attrs: u32) -> &mut Self {
            let mut v = vec![0u8; 0x48];
            v[0x08..0x10].copy_from_slice(&modified.to_le_bytes());
            v[0x20..0x24].copy_from_slice(&attrs.to_le_bytes());
            self.resident(super::ATTR_STANDARD_INFORMATION, "", &v)
        }

        pub fn file_name(&mut self, parent: u64, name: &str, ns: u8) -> &mut Self {
            let n16: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut v = vec![0u8; 0x42 + n16.len()];
            v[0..8].copy_from_slice(&(parent | (1u64 << 48)).to_le_bytes());
            v[0x40] = (n16.len() / 2) as u8;
            v[0x41] = ns;
            v[0x42..].copy_from_slice(&n16);
            self.resident(super::ATTR_FILE_NAME, "", &v)
        }

        /// 終端を書き、更新シーケンス配列を設定して「ディスク上の形」にする。
        pub fn finish(&mut self) -> Vec<u8> {
            let o = self.off;
            self.buf[o..o + 4].copy_from_slice(&super::ATTR_END.to_le_bytes());
            let used = (o + 8) as u32;
            self.buf[0x18..0x1C].copy_from_slice(&used.to_le_bytes());
            let count = u16::from_le_bytes([self.buf[6], self.buf[7]]) as usize;
            let usn = [0x34u8, 0x12];
            self.buf[0x30..0x32].copy_from_slice(&usn);
            for i in 1..count {
                let end = i * 512;
                self.buf[0x30 + i * 2] = self.buf[end - 2];
                self.buf[0x30 + i * 2 + 1] = self.buf[end - 1];
                self.buf[end - 2..end].copy_from_slice(&usn);
            }
            self.buf.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::build::RecBuilder;
    use super::*;

    #[test]
    fn parses_regular_file_with_resident_data() {
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .std_info(133_000_000_000_000_000, 0x20)
            .file_name(5, "HELLO~1.TXT", NAMESPACE_DOS)
            .file_name(5, "hello world.txt", 1)
            .resident(ATTR_DATA, "", b"hello")
            .finish();
        assert!(apply_fixups(&mut raw));
        let p = parse_record(&raw, 40).unwrap();
        assert_eq!(p.base, 40);
        assert!(!p.is_dir);
        assert_eq!(p.names, vec![(5, "hello world.txt".to_owned())]);
        assert_eq!(p.data, Some((5, 0)));
        assert_eq!(p.std_info.unwrap().modified, 133_000_000_000_000_000);
    }

    #[test]
    fn non_resident_compressed_and_ads() {
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .file_name(5, "big.bin", 3)
            .non_resident(
                ATTR_DATA,
                "",
                0,
                65536,
                60000,
                ATTR_FLAG_COMPRESSED,
                Some(16384),
                &[0x11, 0x10, 0x20],
            )
            .resident(ATTR_DATA, "Zone.Identifier", b"[ZoneTransfer]")
            .non_resident(
                ATTR_DATA,
                "big",
                0,
                8192,
                8000,
                0,
                None,
                &[0x11, 0x02, 0x40],
            )
            .finish();
        assert!(apply_fixups(&mut raw));
        let p = parse_record(&raw, 41).unwrap();
        assert_eq!(p.data, Some((60000, 16384)));
        assert_eq!(p.ads, (14 + 8000, 8192));
    }

    #[test]
    fn badclus_unflagged_sparse_counts_only_real_clusters() {
        // $BadClus:$Bad 相当：4KiB クラスタ × 0x10000 クラスタ（256MiB）。
        // 穴 0x8000、不良 1 クラスタ（LCN 0x100）、穴 0x7FFF。スパースフラグなし。
        let clusters = 0x10000u64;
        let vol = clusters * 4096;
        let runs = [
            0x03, 0x00, 0x80, 0x00, // 穴 0x8000
            0x21, 0x01, 0x00, 0x01, // 1 クラスタ @ LCN 0x100
            0x02, 0xFF, 0x7F, // 穴 0x7FFF
        ];
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .file_name(5, "$BadClus", 3)
            .resident(ATTR_DATA, "", b"")
            .non_resident(ATTR_DATA, "$Bad", 0, vol, vol, 0, None, &runs)
            .finish();
        assert!(apply_fixups(&mut raw));
        let p = parse_record(&raw, 8).unwrap();
        assert_eq!(p.ads, (vol, 4096));
    }

    #[test]
    fn unflagged_without_holes_or_partial_extent_keeps_alloc() {
        // 穴なし → 割当サイズのまま
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .file_name(5, "a.bin", 1)
            .non_resident(ATTR_DATA, "", 0, 8192, 8000, 0, None, &[0x11, 0x02, 0x40])
            .finish();
        assert!(apply_fixups(&mut raw));
        assert_eq!(parse_record(&raw, 42).unwrap().data, Some((8000, 8192)));

        // 割当サイズ ÷ クラスタ数 がクラスタサイズとして不自然 → 推定しない
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .file_name(5, "b.bin", 1)
            .non_resident(ATTR_DATA, "", 0, 12288, 12288, 0, None, &[0x01, 0x05])
            .finish();
        assert!(apply_fixups(&mut raw));
        assert_eq!(parse_record(&raw, 43).unwrap().data, Some((12288, 12288)));
    }

    #[test]
    fn directory_with_hardlinks_and_reparse() {
        let mut tag = vec![0u8; 8];
        tag[0..4].copy_from_slice(&0xA000_0003u32.to_le_bytes());
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE | FLAG_DIRECTORY, 0)
            .file_name(5, "a", 1)
            .file_name(77, "b", 0)
            .resident(ATTR_REPARSE_POINT, "", &tag)
            .non_resident(
                ATTR_INDEX_ALLOCATION,
                "$I30",
                0,
                4096,
                4096,
                0,
                None,
                &[0x11, 0x01, 0x05],
            )
            .finish();
        assert!(apply_fixups(&mut raw));
        let p = parse_record(&raw, 50).unwrap();
        assert!(p.is_dir);
        assert_eq!(p.names.len(), 2);
        assert_eq!(p.reparse_tag, Some(0xA000_0003));
        assert_eq!(p.index_alloc, 4096);
    }

    #[test]
    fn extension_record_points_to_base_and_ignores_later_extents() {
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 9 | (3u64 << 48))
            .non_resident(
                ATTR_DATA,
                "",
                100,
                1 << 20,
                1 << 20,
                0,
                None,
                &[0x11, 0x01, 0x05],
            )
            .finish();
        assert!(apply_fixups(&mut raw));
        let p = parse_record(&raw, 60).unwrap();
        assert_eq!(p.base, 9);
        assert_eq!(p.data, None, "VCN 0 以外のエクステントはサイズを持たない");
    }

    #[test]
    fn rejects_unused_torn_and_garbage() {
        let raw = RecBuilder::new(1024, 0, 0).file_name(5, "x", 1).finish();
        let mut r = raw.clone();
        assert!(apply_fixups(&mut r));
        assert!(parse_record(&r, 1).is_none(), "未使用");

        let mut torn = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .file_name(5, "x", 1)
            .finish();
        torn[1022] ^= 0xFF;
        assert!(!apply_fixups(&mut torn), "書きかけのセクタ");

        assert!(parse_record(&[0u8; 1024], 1).is_none());
        assert!(parse_record(b"FILE", 1).is_none());
        let mut junk = vec![0xFFu8; 1024];
        junk[0..4].copy_from_slice(b"FILE");
        let _ = apply_fixups(&mut junk);
        let _ = parse_record(&junk, 1); // パニックしないこと
    }

    #[test]
    fn data_runs_with_negative_offsets_and_sparse() {
        // 長さ 0x18 @ LCN 0x5634, 長さ 0x10 @ -0x10 相対, スパース 0x8
        let runs = [0x21, 0x18, 0x34, 0x56, 0x11, 0x10, 0xF0, 0x01, 0x08, 0x00];
        let v = parse_runs(&runs).unwrap();
        assert_eq!(
            v,
            vec![(Some(0x5634), 0x18), (Some(0x5624), 0x10), (None, 8)]
        );
        assert!(parse_runs(&[0x99]).is_none());
    }

    #[test]
    fn mft_runs_from_record_zero() {
        let mut raw = RecBuilder::new(1024, FLAG_IN_USE, 0)
            .file_name(5, "$MFT", 3)
            .non_resident(
                ATTR_DATA,
                "",
                0,
                4 << 20,
                4 << 20,
                0,
                None,
                &[0x31, 0x40, 0x00, 0x00, 0x0C],
            )
            .finish();
        assert!(apply_fixups(&mut raw));
        assert_eq!(mft_data_runs(&raw).unwrap(), vec![(Some(0x0C_0000), 0x40)]);
    }
}
