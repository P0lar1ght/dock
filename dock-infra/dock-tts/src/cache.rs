//! 合成过的句子落盘：`<目录>/<哈希>.wav`。满了从最久没用的删起。

use std::path::PathBuf;
use std::time::SystemTime;

use sha2::{Digest, Sha256};

const MAX_TOTAL: u64 = 200 << 20;
/// 删到这么多为止，免得每存一句都要扫一遍再删一个。
const TRIM_TO: u64 = 150 << 20;

pub(crate) struct Cache {
    dir: PathBuf,
    max: u64,
    trim_to: u64,
}

/// 每段前面带长度，拼接时不会串（"ab"+"c" ≠ "a"+"bc"）。
pub(crate) fn key(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl Cache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            max: MAX_TOTAL,
            trim_to: TRIM_TO,
        }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.wav"))
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key);
        let bytes = std::fs::read(&path).ok()?;
        // 记一下刚用过；记不上也没关系。
        if let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    pub fn put(&self, key: &str, bytes: &[u8]) {
        let tmp = self.dir.join(format!("{key}.{}.tmp", std::process::id()));
        let written = std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, self.path(key)));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        self.trim();
    }

    fn trim(&self) {
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = dir
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "wav"))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= self.max {
            return;
        }
        files.sort();
        for (_, len, path) in files {
            if total <= self.trim_to {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn key_does_not_run_parts_together() {
        assert_ne!(key(&["ab", "c"]), key(&["a", "bc"]));
        assert_eq!(key(&["a"]).len(), 64);
    }

    #[test]
    fn full_cache_drops_the_least_recently_used() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache {
            dir: dir.path().to_path_buf(),
            max: 25,
            trim_to: 20,
        };
        for (i, k) in ["a", "b"].iter().enumerate() {
            cache.put(k, &[0; 10]);
            let f = std::fs::File::options()
                .write(true)
                .open(cache.path(k))
                .unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(100 - i as u64))
                .unwrap();
        }
        assert!(cache.get("a").is_some(), "用过一次，a 比 b 新");
        cache.put("c", &[0; 10]);
        assert!(cache.get("b").is_none());
        assert!(cache.get("a").is_some() && cache.get("c").is_some());
    }
}
