//! 每个范围的 `memory_state.sqlite` 里 `meta` 表记的几项运行状态：上次整理（dream）的时间、
//! 「谁在整理」的认领。多个 Dock 进程共用一份记忆目录，认领保证同一时间只有一个去整理。

use rusqlite::{params, Connection, OptionalExtension};

use crate::layout::ScopePaths;

const LAST_DREAM_AT: &str = "last_dream_at";
const DREAM_CLAIM: &str = "dream_claim";

fn open(scope: &ScopePaths) -> rusqlite::Result<Connection> {
    let path = scope.root.join("memory_state.sqlite");
    if !path.is_file() {
        crate::layout::ensure_state_db(&path)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    }
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(db)
}

/// 上次整理完的时间（Unix 秒）；没整理过是 `None`。
pub fn last_dream_at(scope: &ScopePaths) -> Option<i64> {
    open(scope)
        .ok()?
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![LAST_DREAM_AT],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()??
        .parse()
        .ok()
}

pub fn set_last_dream_at(scope: &ScopePaths, at: i64) -> rusqlite::Result<()> {
    open(scope)?.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
        params![LAST_DREAM_AT, at.to_string()],
    )?;
    Ok(())
}

/// 抢整理认领：没人持有、或别人的认领早于 `now - ttl`（持有的进程多半崩了）才抢得到。
/// 抢到了回一个令牌，释放时凭它只删自己的那份——整理超过 `ttl` 被别人接手后，
/// 原来那个进程收尾时不能把接手者的认领删掉。
pub fn try_claim_dream(scope: &ScopePaths, now: i64, ttl: i64) -> Option<String> {
    let db = open(scope).ok()?;
    // 值是「时间 持有者」：SQLite 把它转整数时取开头的数字，过期判断照旧。
    // 同一进程里也不重：进程号 + 纳秒 + 递增序号。
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let token = format!(
        "{now} {}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let changed = db
        .execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value \
             WHERE CAST(meta.value AS INTEGER) <= ?3",
            params![DREAM_CLAIM, token, now - ttl],
        )
        .ok()?;
    (changed == 1).then_some(token)
}

/// 释放自己的整理认领（令牌对不上就是已经被别人接手了，不动）。
pub fn release_dream_claim(scope: &ScopePaths, token: &str) {
    if let Ok(db) = open(scope) {
        let _ = db.execute(
            "DELETE FROM meta WHERE key = ?1 AND value = ?2",
            params![DREAM_CLAIM, token],
        );
    }
}

/// 收件箱里待整理的观察有几篇（含旧版平铺在 `observations/` 下的）。
pub fn pending_observations(scope: &ScopePaths) -> usize {
    let count = |dir: &std::path::Path| {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| {
                        let p = e.path();
                        p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("md")
                    })
                    .count()
            })
            .unwrap_or(0)
    };
    count(&scope.inbox) + count(&scope.observations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::MemoryRoot;
    use std::path::Path;

    #[test]
    fn dream_time_round_trips_and_the_claim_is_exclusive_until_it_expires() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/state-proj"));
        root.ensure_layout().unwrap();
        let scope = &root.workspace;
        assert_eq!(last_dream_at(scope), None);
        set_last_dream_at(scope, 1_000).unwrap();
        assert_eq!(last_dream_at(scope), Some(1_000));

        let first = try_claim_dream(scope, 2_000, 900).expect("没人持有");
        assert!(
            try_claim_dream(scope, 2_100, 900).is_none(),
            "别人持有、没过期"
        );
        let second = try_claim_dream(scope, 3_000, 900).expect("过期了可以接手");
        // 原来那个进程收尾：令牌对不上，不能删掉接手者的认领。
        release_dream_claim(scope, &first);
        assert!(
            try_claim_dream(scope, 3_001, 900).is_none(),
            "接手者的认领被删了"
        );
        release_dream_claim(scope, &second);
        assert!(try_claim_dream(scope, 3_002, 900).is_some());
    }

    #[test]
    fn pending_observations_counts_inbox_and_flat_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/state-count"));
        root.ensure_layout().unwrap();
        std::fs::write(root.global.inbox.join("a.md"), "x").unwrap();
        std::fs::write(root.global.inbox.join("b.txt"), "x").unwrap();
        std::fs::write(root.global.observations.join("c.md"), "x").unwrap();
        assert_eq!(pending_observations(&root.global), 2);
    }
}
