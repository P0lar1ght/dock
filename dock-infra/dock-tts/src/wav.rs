//! 只认够用的 WAV：找到 `fmt ` 和 `data`，算时长，补好流式服务写不出的长度。

struct Layout {
    byte_rate: u32,
    /// `data` 块的长度字段在哪。
    data_len_at: usize,
    data_start: usize,
    data_len: usize,
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn layout(b: &[u8]) -> Result<Layout, String> {
    if b.get(0..4) != Some(b"RIFF") || b.get(8..12) != Some(b"WAVE") {
        return Err("语音服务回的不是 WAV（要支持 response_format = \"wav\"）".into());
    }
    let bad = || "语音服务回的 WAV 不完整".to_string();
    let mut byte_rate = None;
    let mut at = 12;
    loop {
        let id = b.get(at..at + 4).ok_or_else(bad)?;
        let len = u32_at(b, at + 4).ok_or_else(bad)? as usize;
        let body = at + 8;
        if id == b"data" {
            let byte_rate = byte_rate.filter(|r| *r > 0).ok_or_else(bad)?;
            return Ok(Layout {
                byte_rate,
                data_len_at: at + 4,
                data_start: body,
                data_len: len.min(b.len() - body),
            });
        }
        if id == b"fmt " {
            byte_rate = Some(u32_at(b, body + 8).ok_or_else(bad)?);
        }
        at = body.checked_add(len + (len & 1)).ok_or_else(bad)?;
    }
}

pub fn seconds(wav: &[u8]) -> Result<f64, String> {
    let l = layout(wav)?;
    let s = l.data_len as f64 / f64::from(l.byte_rate);
    if s <= 0.0 {
        return Err("语音服务回的音频是空的".into());
    }
    Ok(s)
}

/// 边生成边发的服务把长度写成 0 或 0xFFFFFFFF：按实际大小改回来，浏览器才解得开。
pub fn repair(mut wav: Vec<u8>) -> Result<Vec<u8>, String> {
    let l = layout(&wav)?;
    let declared = u32_at(&wav, l.data_len_at).unwrap_or(0) as usize;
    let actual = wav.len() - l.data_start;
    if declared == 0 || declared > actual {
        let riff = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&riff.to_le_bytes());
        wav[l.data_len_at..l.data_len_at + 4].copy_from_slice(&(actual as u32).to_le_bytes());
    }
    Ok(wav)
}

#[cfg(test)]
pub(crate) fn sample(ms: usize, declared: Option<u32>) -> Vec<u8> {
    let data = vec![0u8; ms * 48]; // 24 kHz 单声道 16 位 = 每毫秒 48 字节
    let mut b = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(24_000u32.to_le_bytes());
    b.extend(48_000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"LIST\x03\0\0\0abc\0"); // 奇数长度的块要补一字节
    b.extend(b"data");
    b.extend(declared.unwrap_or(data.len() as u32).to_le_bytes());
    b.extend(data);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_duration_past_extra_chunks() {
        assert!((seconds(&sample(1500, None)).unwrap() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn repairs_streaming_headers() {
        for declared in [0, u32::MAX] {
            let fixed = repair(sample(500, Some(declared))).unwrap();
            assert!((seconds(&fixed).unwrap() - 0.5).abs() < 1e-9);
            assert_eq!(u32_at(&fixed, 4).unwrap() as usize, fixed.len() - 8);
        }
    }

    #[test]
    fn rejects_what_is_not_wav_or_is_cut_short() {
        assert!(seconds(b"ID3 mp3").is_err());
        assert!(seconds(&sample(10, None)[..30]).is_err());
        assert!(seconds(&sample(0, None)).is_err());
        let mut endless = sample(10, None);
        endless[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(seconds(&endless).is_err());
    }
}
