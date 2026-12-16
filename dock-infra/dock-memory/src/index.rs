//! SQLite-backed memory index with FTS5 + optional sqlite-vec KNN.
//!
//! Call [`init_sqlite_vec`] once before opening indexes. Missing vec → FTS-only.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Once;

use rusqlite::{params, Connection, OptionalExtension};

use crate::chunker::{chunk_hash, chunk_markdown, ChunkConfig};
use crate::query_expansion::extract_keywords;
use crate::schema;
use crate::tokenize;

static SQLITE_VEC_INIT: Once = Once::new();

/// Register sqlite-vec globally (safe to call repeatedly).
pub fn init_sqlite_vec() {
    SQLITE_VEC_INIT.call_once(|| {
        // SAFETY: sqlite_vec::sqlite3_vec_init matches sqlite3_auto_extension ABI.
        // Pin sqlite-vec =0.1.7-alpha.2; bump must re-verify.
        unsafe {
            rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut rusqlite::ffi::sqlite3,
                    *mut *mut std::ffi::c_char,
                    *const rusqlite::ffi::sqlite3_api_routines,
                ) -> i32,
            >(
                sqlite_vec::sqlite3_vec_init as *const (),
            )));
        }
    });
}

#[derive(Debug, Clone)]
pub struct ChunkRecord {
    pub id: String,
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
    pub source: String,
    pub access_count: i64,
    pub created_at: i64,
    /// 这篇笔记 frontmatter 的 `kind` / `status` / `anchor`（[`crate::record`]）。
    pub kind: String,
    pub status: String,
    pub anchor: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FtsHit {
    pub chunk_id: String,
    pub rank: f64,
}

#[derive(Debug, Clone)]
pub struct FtsResult {
    pub chunk_id: String,
    pub rowid: i64,
    pub rank: f64,
}

/// Tool-facing hit (keeps Stage-3 API).
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
    pub source: String,
    pub score: f64,
    /// 「负向 · 已推翻 · 锚点 `…`」「已被替代」这样的一串说明；没有就是空。
    pub meta: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ReindexResult {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

/// Embedding dimension for a new index when the caller does not specify one.
pub const DEFAULT_EMBEDDING_DIMENSIONS: usize = 1024;

/// The embedding dimension an existing index was built with, if any.
fn stored_dimensions(db_path: &Path) -> Option<usize> {
    if !db_path.is_file() {
        return None;
    }
    let db =
        Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.query_row(schema::GET_META_SQL, params!["embedding_dimensions"], |r| {
        r.get::<_, String>(0)
    })
    .ok()?
    .parse()
    .ok()
}

/// 一个块在库里的样子：`(hash, rowid, text, source)`。
type ChunkRow = (String, i64, String, String);

pub struct MemoryIndex {
    db: Connection,
    chunk_config: ChunkConfig,
    vec_available: bool,
    embedding_dimensions: usize,
}

impl MemoryIndex {
    /// Open or create without caring about the embedding dimension (FTS-only
    /// callers: flush, remember, watcher sync, forget).
    ///
    /// Keeps whatever dimension the database already records, falling back to
    /// [`DEFAULT_EMBEDDING_DIMENSIONS`] for a new one. Passing a fixed default here
    /// instead would count as a dimension change on any index built with a
    /// different embedding model and drop every stored vector on each open.
    pub fn open_or_create(db_path: &Path) -> Result<Self, rusqlite::Error> {
        let dimensions = stored_dimensions(db_path).unwrap_or(DEFAULT_EMBEDDING_DIMENSIONS);
        Self::open_or_create_with_dimensions(db_path, dimensions)
    }

    pub fn open_or_create_with_dimensions(
        db_path: &Path,
        dimensions: usize,
    ) -> Result<Self, rusqlite::Error> {
        init_sqlite_vec();
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let db = Connection::open(db_path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let _ = db.execute_batch("PRAGMA journal_mode=WAL;");

        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);
        let want = schema::SCHEMA_VERSION.to_string();
        if stored.as_deref().is_some_and(|v| v != want) {
            let _ = db.execute_batch(
                "
                DROP TABLE IF EXISTS chunks_vec;
                DROP TABLE IF EXISTS chunks_fts;
                DROP TABLE IF EXISTS chunks;
                DROP TABLE IF EXISTS meta;
                ",
            );
        }

        let vec_available =
            match db.query_row("SELECT vec_version()", [], |r| r.get::<_, String>(0)) {
                Ok(v) => {
                    tracing::info!(version = %v, "sqlite-vec loaded");
                    true
                }
                Err(_) => {
                    static WARNED: Once = Once::new();
                    WARNED.call_once(|| {
                        tracing::warn!("sqlite-vec not available, FTS-only memory search");
                    });
                    false
                }
            };

        db.execute_batch(&schema::schema_sql(dimensions, vec_available))?;
        db.execute(schema::UPSERT_META_SQL, params!["schema_version", want])?;

        let stored_dims: Option<String> = db
            .query_row(schema::GET_META_SQL, params!["embedding_dimensions"], |r| {
                r.get(0)
            })
            .optional()?;
        match stored_dims {
            Some(ref s) if s.parse::<usize>().ok() == Some(dimensions) => {}
            Some(ref s) => {
                tracing::warn!(
                    stored = %s,
                    requested = dimensions,
                    "embedding dimension mismatch, recreating chunks_vec"
                );
                if vec_available {
                    let _ = db.execute("DROP TABLE IF EXISTS chunks_vec", []);
                    db.execute_batch(&format!(
                        "CREATE VIRTUAL TABLE IF NOT EXISTS chunks_vec USING vec0(\n    \
                         chunk_id TEXT PRIMARY KEY,\n    \
                         embedding FLOAT[{dimensions}]\n);"
                    ))?;
                }
                db.execute(
                    schema::UPSERT_META_SQL,
                    params!["embedding_dimensions", dimensions.to_string()],
                )?;
            }
            None => {
                db.execute(
                    schema::UPSERT_META_SQL,
                    params!["embedding_dimensions", dimensions.to_string()],
                )?;
            }
        }

        // Ensure access_count column on older DBs created before this field.
        let _ = db.execute(
            "ALTER TABLE chunks ADD COLUMN access_count INTEGER DEFAULT 0",
            [],
        );
        let _ = db.execute("ALTER TABLE chunks ADD COLUMN last_accessed INTEGER", []);
        // frontmatter 字段（`crate::record`）：补列而不是升版本重建——重建会连向量一起丢，
        // 配了嵌入的要花钱重算。旧条目在对盘（`search::reconcile`）重建这个范围时补上值。
        let _ = db.execute(
            "ALTER TABLE chunks ADD COLUMN kind TEXT NOT NULL DEFAULT 'fact'",
            [],
        );
        let _ = db.execute(
            "ALTER TABLE chunks ADD COLUMN status TEXT NOT NULL DEFAULT 'open'",
            [],
        );
        let _ = db.execute("ALTER TABLE chunks ADD COLUMN anchor TEXT", []);
        let _ = db.execute("ALTER TABLE chunks ADD COLUMN supersedes TEXT", []);

        Ok(Self {
            db,
            chunk_config: ChunkConfig::default(),
            vec_available,
            embedding_dimensions: dimensions,
        })
    }

    pub fn vec_available(&self) -> bool {
        self.vec_available
    }

    pub fn embedding_dimensions(&self) -> usize {
        self.embedding_dimensions
    }

    pub fn is_empty(&self) -> bool {
        self.db
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get::<_, i64>(0))
            .map(|n| n == 0)
            .unwrap_or(true)
    }

    pub fn reindex_file(
        &mut self,
        path: &Path,
        source: &str,
    ) -> Result<ReindexResult, rusqlite::Error> {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return Ok(ReindexResult::default()),
        };
        self.reindex_content(path, source, &content)
    }

    pub fn reindex_content(
        &mut self,
        path: &Path,
        source: &str,
        content: &str,
    ) -> Result<ReindexResult, rusqlite::Error> {
        // frontmatter 不进检索块（短笔记的摘录里会带 `kind:` 这些行，长的会单独成一块）；
        // 行号还按原文件算。
        let (_, body) = crate::record::split_frontmatter(content);
        let offset = crate::record::body_start_line(content);
        let mut new_chunks = chunk_markdown(body, &self.chunk_config);
        for chunk in &mut new_chunks {
            chunk.start_line += offset;
            chunk.end_line += offset;
        }
        let path_str = path.to_string_lossy().to_string();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        let mut result = ReindexResult::default();
        let mut seen_ids = std::collections::HashSet::new();

        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing = Self::get_chunks_for_path(&tx, &path_str)?;

        for (i, chunk) in new_chunks.iter().enumerate() {
            let chunk_id = format!("{path_str}:{i}");
            let hash = chunk_hash(&chunk.text);
            seen_ids.insert(chunk_id.clone());

            match existing.get(&chunk_id) {
                Some(old) if old.0 == hash => {
                    // 内容没变、来源标签变了（以前按当前项目分错的）：只改标签。
                    if old.3 != source {
                        tx.execute(
                            "UPDATE chunks SET source = ?1 WHERE id = ?2",
                            params![source, chunk_id],
                        )?;
                    }
                }
                Some(old) => {
                    tx.execute(
                        "UPDATE chunks SET text = ?1, hash = ?2, start_line = ?3, \
                         end_line = ?4, updated_at = ?5 WHERE id = ?6",
                        params![
                            chunk.text,
                            hash,
                            chunk.start_line as i64,
                            chunk.end_line as i64,
                            now,
                            chunk_id
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO chunks_fts(chunks_fts, rowid, text) VALUES('delete', ?1, ?2)",
                        params![old.1, fts_text(&old.2)],
                    )?;
                    let rid: i64 = tx.query_row(
                        "SELECT rowid FROM chunks WHERE id = ?1",
                        params![chunk_id],
                        |r| r.get(0),
                    )?;
                    tx.execute(
                        "INSERT INTO chunks_fts(rowid, text) VALUES (?1, ?2)",
                        params![rid, fts_text(&chunk.text)],
                    )?;
                    if self.vec_available {
                        let _ = tx.execute(
                            "DELETE FROM chunks_vec WHERE chunk_id = ?1",
                            params![chunk_id],
                        );
                    }
                    result.updated += 1;
                }
                None => {
                    tx.execute(
                        "INSERT INTO chunks (id, path, start_line, end_line, text, hash, source, \
                         created_at, updated_at, access_count) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0)",
                        params![
                            chunk_id,
                            path_str,
                            chunk.start_line as i64,
                            chunk.end_line as i64,
                            chunk.text,
                            hash,
                            source,
                            now,
                            now,
                        ],
                    )?;
                    let rowid = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO chunks_fts(rowid, text) VALUES (?1, ?2)",
                        params![rowid, fts_text(&chunk.text)],
                    )?;
                    result.added += 1;
                }
            }
        }

        for (old_id, old) in &existing {
            if !seen_ids.contains(old_id) {
                tx.execute(
                    "INSERT INTO chunks_fts(chunks_fts, rowid, text) VALUES('delete', ?1, ?2)",
                    params![old.1, fts_text(&old.2)],
                )?;
                if self.vec_available {
                    let _ = tx.execute(
                        "DELETE FROM chunks_vec WHERE chunk_id = ?1",
                        params![old_id],
                    );
                }
                tx.execute("DELETE FROM chunks WHERE id = ?1", params![old_id])?;
                result.removed += 1;
            }
        }

        // frontmatter 的字段整篇一份，记在每一块上（正文没变、只改了 frontmatter 的块也要跟着改）。
        let meta = crate::record::parse_note(content).meta;
        let supersedes = (!meta.supersedes.is_empty())
            .then(|| serde_json::to_string(&meta.supersedes).unwrap_or_default());
        tx.execute(
            "UPDATE chunks SET kind = ?1, status = ?2, anchor = ?3, supersedes = ?4 WHERE path = ?5",
            params![
                meta.kind.as_str(),
                meta.status.as_str(),
                meta.anchor,
                supersedes,
                path_str
            ],
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// 被 `supersedes` 点名替代的笔记：`(范围前缀, 小写文件名)`。只认同一个范围里的——
    /// 前缀取写 `supersedes` 的那篇所在的范围（`prefixes` 里的哪一个）；`prefixes` 为空时
    /// 前缀是空串（不分范围）。
    pub fn superseded_names(
        &self,
        prefixes: &[String],
    ) -> Result<std::collections::HashSet<(String, String)>, rusqlite::Error> {
        let mut vals: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
        let filter = if prefixes.is_empty() {
            String::new()
        } else {
            let any = prefixes
                .iter()
                .map(|p| {
                    vals.push(Box::new(p.clone()));
                    let n = vals.len();
                    format!("substr(path, 1, length(?{n})) = ?{n}")
                })
                .collect::<Vec<_>>()
                .join(" OR ");
            format!(" AND ({any})")
        };
        let sql = format!(
            "SELECT DISTINCT path, supersedes FROM chunks WHERE supersedes IS NOT NULL{filter}"
        );
        let mut stmt = self.db.prepare(&sql)?;
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            vals.iter().map(|b| b.as_ref()).collect();
        let rows = stmt.query_map(params_ref.as_slice(), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = std::collections::HashSet::new();
        for row in rows {
            let (path, json) = row?;
            let scope = scope_prefix(prefixes, &path);
            let names: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
            out.extend(names.into_iter().map(|n| (scope.clone(), n.to_lowercase())));
        }
        Ok(out)
    }

    fn get_chunks_for_path(
        db: &Connection,
        path: &str,
    ) -> Result<HashMap<String, ChunkRow>, rusqlite::Error> {
        let mut stmt =
            db.prepare("SELECT id, hash, rowid, text, source FROM chunks WHERE path = ?1")?;
        let rows = stmt.query_map(params![path], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ),
            ))
        })?;
        let mut map = HashMap::new();
        for r in rows {
            let (id, v) = r?;
            map.insert(id, v);
        }
        Ok(map)
    }

    pub fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<FtsResult>, rusqlite::Error> {
        self.search_fts_scoped(query, limit, &[], &[])
    }

    /// FTS restricted to given source labels (e.g. evergreen boost).
    pub fn search_fts_by_sources(
        &self,
        query: &str,
        limit: usize,
        sources: &[&str],
    ) -> Result<Vec<FtsResult>, rusqlite::Error> {
        self.search_fts_scoped(query, limit, sources, &[])
    }

    /// 全文检索，可按来源标签和路径前缀筛（都是空 = 不筛）。
    ///
    /// 检索库是所有项目共用的，`prefixes` 给的是这个项目认的范围目录
    /// （[`crate::MemoryRoot::search_prefixes`]）；筛选在 `LIMIT` 之前做，候选数不被别的项目占掉。
    ///
    /// 多个词按**笔记**求交：每个词都要在这篇笔记里出现，不要求落在同一块（块是切出来的，
    /// 1600 字节上下，词多了很容易分在不同块）。候选是这些笔记里含任意一个词的块，按 BM25 排。
    pub fn search_fts_scoped(
        &self,
        query: &str,
        limit: usize,
        sources: &[&str],
        prefixes: &[String],
    ) -> Result<Vec<FtsResult>, rusqlite::Error> {
        let terms = fts_terms(query);
        if terms.is_empty() {
            return Ok(vec![]);
        }
        let mut vals: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
        vals.push(Box::new(terms.join(" OR ")));
        vals.push(Box::new(limit as i64));
        let mut filters = String::new();
        if terms.len() > 1 {
            let every = terms
                .iter()
                .map(|term| {
                    vals.push(Box::new(term.clone()));
                    format!(
                        "SELECT path FROM chunks WHERE rowid IN \
                         (SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?{})",
                        vals.len()
                    )
                })
                .collect::<Vec<_>>()
                .join(" INTERSECT ");
            filters.push_str(&format!(" AND c.path IN ({every})"));
        }
        if !sources.is_empty() {
            let placeholders = sources
                .iter()
                .map(|s| {
                    vals.push(Box::new(s.to_string()));
                    format!("?{}", vals.len())
                })
                .collect::<Vec<_>>()
                .join(", ");
            filters.push_str(&format!(" AND c.source IN ({placeholders})"));
        }
        if !prefixes.is_empty() {
            let any = prefixes
                .iter()
                .map(|p| {
                    vals.push(Box::new(p.clone()));
                    let n = vals.len();
                    format!("substr(c.path, 1, length(?{n})) = ?{n}")
                })
                .collect::<Vec<_>>()
                .join(" OR ");
            filters.push_str(&format!(" AND ({any})"));
        }
        let sql = format!(
            "SELECT c.id, c.rowid, f.rank FROM chunks_fts f \
             JOIN chunks c ON f.rowid = c.rowid \
             WHERE chunks_fts MATCH ?1{filters} \
             ORDER BY f.rank LIMIT ?2"
        );
        let mut stmt = self.db.prepare(&sql)?;
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            vals.iter().map(|b| b.as_ref()).collect();
        let rows = stmt.query_map(params_ref.as_slice(), |row| {
            Ok(FtsResult {
                chunk_id: row.get(0)?,
                rowid: row.get(1)?,
                rank: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    pub fn get_chunk(&self, id: &str) -> Result<Option<ChunkRecord>, rusqlite::Error> {
        let mut stmt = self.db.prepare(
            "SELECT id, path, start_line, end_line, text, source, \
             COALESCE(access_count, 0), created_at, kind, status, anchor \
             FROM chunks WHERE id = ?1",
        )?;
        let result = stmt
            .query_row(params![id], |row| {
                Ok(ChunkRecord {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    start_line: row.get::<_, i64>(2)? as usize,
                    end_line: row.get::<_, i64>(3)? as usize,
                    text: row.get(4)?,
                    source: row.get(5)?,
                    access_count: row.get(6)?,
                    created_at: row.get(7)?,
                    kind: row.get(8)?,
                    status: row.get(9)?,
                    anchor: row.get(10)?,
                })
            })
            .optional()?;
        Ok(result)
    }

    pub fn chunks_without_embeddings(&self) -> Result<Vec<(String, String)>, rusqlite::Error> {
        if !self.vec_available {
            return Ok(vec![]);
        }
        // vec0 may not expose a simple LEFT JOIN; try chunks_vec_info-style.
        // Grok uses chunks_vec_rowids; fall back to all chunks if join fails.
        let sql = "SELECT c.id, c.text FROM chunks c \
             WHERE c.id NOT IN (SELECT chunk_id FROM chunks_vec)";
        match self.db.prepare(sql) {
            Ok(mut stmt) => {
                let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect()
            }
            Err(_) => Ok(vec![]),
        }
    }

    pub fn upsert_embedding(
        &self,
        chunk_id: &str,
        embedding: &[f32],
    ) -> Result<(), rusqlite::Error> {
        if !self.vec_available {
            return Ok(());
        }
        let blob = embedding_to_bytes(embedding);
        self.db.execute(
            "INSERT OR REPLACE INTO chunks_vec(chunk_id, embedding) VALUES (?1, ?2)",
            params![chunk_id, blob],
        )?;
        Ok(())
    }

    pub fn vector_search(
        &self,
        embedding: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f64)>, rusqlite::Error> {
        if !self.vec_available {
            return Ok(vec![]);
        }
        let blob = embedding_to_bytes(embedding);
        let mut stmt = self.db.prepare(
            "SELECT chunk_id, distance FROM chunks_vec \
             WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance",
        )?;
        let rows = stmt.query_map(params![blob, limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, f64::from(row.get::<_, f32>(1)?)))
        })?;
        rows.collect()
    }

    /// [`Self::vector_search`]，只留路径落在 `prefixes` 里的（空 = 不筛）。
    ///
    /// KNN 没法在 vec0 里按路径筛：先多取几倍候选再筛，不够就逐步放大重查
    /// （最多 4096 个候选）。
    pub fn vector_search_scoped(
        &self,
        embedding: &[f32],
        limit: usize,
        prefixes: &[String],
    ) -> Result<Vec<(String, f64)>, rusqlite::Error> {
        if prefixes.is_empty() {
            return self.vector_search(embedding, limit);
        }
        // 先多取 4 倍，筛完不够、又还没取到底就再放大 4 倍重查，最多取到 MAX_K。
        const MAX_K: usize = 4096;
        let mut stmt = self.db.prepare("SELECT path FROM chunks WHERE id = ?1")?;
        let mut k = limit.saturating_mul(4).max(1);
        loop {
            let candidates = self.vector_search(embedding, k)?;
            let exhausted = candidates.len() < k;
            let mut out = Vec::with_capacity(limit);
            for (id, distance) in candidates {
                let path: Option<String> = stmt.query_row(params![id], |r| r.get(0)).optional()?;
                if path.is_some_and(|p| prefixes.iter().any(|pre| p.starts_with(pre.as_str()))) {
                    out.push((id, distance));
                    if out.len() == limit {
                        break;
                    }
                }
            }
            if out.len() == limit || exhausted || k >= MAX_K {
                return Ok(out);
            }
            k = k.saturating_mul(4).min(MAX_K);
        }
    }

    /// 检索库里出现过的所有文件路径（清理用）。
    pub fn indexed_paths(&self) -> Result<Vec<String>, rusqlite::Error> {
        let mut stmt = self.db.prepare("SELECT DISTINCT path FROM chunks")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    /// Remove all chunks for `path` from chunks / FTS / vec.
    pub fn delete_path(&mut self, path: &Path) -> Result<usize, rusqlite::Error> {
        let path_str = path.to_string_lossy().to_string();
        let existing = Self::get_chunks_for_path(&self.db, &path_str)?;
        if existing.is_empty() {
            return Ok(0);
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut removed = 0usize;
        for (id, old) in &existing {
            tx.execute(
                "INSERT INTO chunks_fts(chunks_fts, rowid, text) VALUES('delete', ?1, ?2)",
                params![old.1, fts_text(&old.2)],
            )?;
            if self.vec_available {
                let _ = tx.execute("DELETE FROM chunks_vec WHERE chunk_id = ?1", params![id]);
            }
            tx.execute("DELETE FROM chunks WHERE id = ?1", params![id])?;
            removed += 1;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Legacy helper: FTS → SearchHit (no MMR). Prefer [`crate::search::search_memory`].
    pub fn search(
        &self,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchHit>, rusqlite::Error> {
        let fts = self.search_fts(query, max_results.max(1))?;
        let mut out = Vec::with_capacity(fts.len());
        for hit in fts {
            if let Some(chunk) = self.get_chunk(&hit.chunk_id)? {
                let score = 1.0 / (1.0 + (-hit.rank).max(0.0));
                out.push(SearchHit {
                    path: chunk.path,
                    start_line: chunk.start_line,
                    end_line: chunk.end_line,
                    text: chunk.text,
                    source: chunk.source,
                    score,
                    meta: String::new(),
                });
            }
        }
        Ok(out)
    }

    pub fn reindex_tree(
        &mut self,
        root: &crate::layout::MemoryRoot,
    ) -> Result<usize, rusqlite::Error> {
        Ok(self.reindex_scope(&root.global, "global")?
            + self.reindex_scope(&root.workspace, "workspace")?)
    }

    /// 一个范围目录下的笔记（主题、收件箱、旧版平铺观察）按内容哈希增量重建。
    pub fn reindex_scope(
        &mut self,
        scope: &crate::layout::ScopePaths,
        source: &str,
    ) -> Result<usize, rusqlite::Error> {
        let mut n = self.reindex_dir(&scope.topics, source, true)?;
        n += self.reindex_dir(&scope.inbox, source, false)?;
        n += self.reindex_flat_observations(&scope.observations, source)?;
        Ok(n)
    }

    fn reindex_flat_observations(
        &mut self,
        observations: &Path,
        source: &str,
    ) -> Result<usize, rusqlite::Error> {
        let Ok(entries) = std::fs::read_dir(observations) else {
            return Ok(0);
        };
        let mut n = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let r = self.reindex_file(&path, source)?;
            n += r.added + r.updated;
        }
        Ok(n)
    }

    fn reindex_dir(
        &mut self,
        dir: &Path,
        source: &str,
        recurse: bool,
    ) -> Result<usize, rusqlite::Error> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(0);
        };
        let mut n = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if recurse {
                    n += self.reindex_dir(&path, source, true)?;
                }
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let r = self.reindex_file(&path, source)?;
            n += r.added + r.updated;
        }
        Ok(n)
    }
}

/// `path` 落在 `prefixes` 里的哪一个（范围前缀）；`prefixes` 为空或都不是时是空串。
pub fn scope_prefix(prefixes: &[String], path: &str) -> String {
    prefixes
        .iter()
        .find(|p| path.starts_with(p.as_str()))
        .cloned()
        .unwrap_or_default()
}

/// Build one FTS5 MATCH expression per keyword of free text.
///
/// Every keyword must appear (the caller intersects them per note). OR alone made
/// queries like `"Lynn Dock review style"` match notes that only mention Dock.
///
/// CJK text is normalized the same way as at index time: a run like `语言偏好`
/// becomes overlapping bigrams (`语言 言偏 偏好`) so a single Chinese keyword can
/// match inside a longer run. The bigrams of one keyword are ANDed into a single
/// expression so they still have to meet in one chunk. Terms containing FTS5
/// syntax characters such as `dock.1` or `agent/pre-step` are wrapped as phrases
/// instead of raising a syntax error.
fn fts_terms(query: &str) -> Vec<String> {
    extract_keywords(query)
        .into_iter()
        .filter_map(|keyword| {
            // A keyword may mix scripts; the bigram expansion must match the
            // stored text token-for-token.
            let tokens: Vec<String> = tokenize::tokenize_for_fts(&keyword)
                .iter()
                .map(|token| tokenize::escape_fts_term(token))
                .collect();
            match tokens.len() {
                0 => None,
                1 => tokens.into_iter().next(),
                _ => Some(format!("({})", tokens.join(" AND "))),
            }
        })
        .collect()
}

/// Normalize chunk text for FTS indexing.
///
/// CJK runs become overlapping bigrams so a single Chinese keyword can match
/// inside a longer run; everything else is unchanged. Inserted text and the
/// text supplied to FTS5 `'delete'` statements must both go through this so the
/// indexed tokens stay in sync.
fn fts_text(text: &str) -> String {
    tokenize::tokenize_for_fts(text).join(" ")
}

fn embedding_to_bytes(embedding: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(embedding.len() * 4);
    for v in embedding {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::MemoryRoot;

    #[test]
    fn fts_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-proj"));
        root.ensure_layout().unwrap();
        let topic = root.workspace.topics.join("rust.md");
        std::fs::write(
            &topic,
            "## Ownership\n\nrust ownership and borrowing rules\n",
        )
        .unwrap();

        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        let r = idx.reindex_file(&topic, "workspace").unwrap();
        assert!(r.added >= 1);

        let hits = idx.search("rust ownership", 5).unwrap();
        assert!(!hits.is_empty());
        assert!(hits
            .first()
            .unwrap()
            .text
            .to_lowercase()
            .contains("ownership"));
    }

    #[test]
    fn delete_path_removes_chunks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/del-proj"));
        root.ensure_layout().unwrap();
        let topic = root.global.topics.join("gone.md");
        std::fs::write(&topic, "## Gone\n\ndelete me soon\n").unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&topic, "global").unwrap();
        assert!(!idx.search("delete me", 5).unwrap().is_empty());
        let n = idx.delete_path(&topic).unwrap();
        assert!(n >= 1);
        assert!(idx.search("delete me", 5).unwrap().is_empty());
        assert_eq!(idx.delete_path(&topic).unwrap(), 0);
    }

    #[test]
    fn fts_terms_one_expression_per_keyword() {
        assert_eq!(
            fts_terms("Lynn Dock review style"),
            vec!["lynn", "dock", "review", "style"]
        );
        assert_eq!(fts_terms("blake3"), vec!["blake3"]);
        assert!(fts_terms("what is that?").is_empty());
        assert_eq!(
            fts_terms("语言偏好 dock"),
            vec!["(语言 AND 言偏 AND 偏好)", "dock"]
        );
    }

    #[test]
    fn fts_and_does_not_match_partial_overlap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-and-partial"));
        root.ensure_layout().unwrap();
        let topic = root.workspace.topics.join("dock-only.md");
        std::fs::write(
            &topic,
            "## Dock notes\n\nDock ships a TUI and a memory index.\n",
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&topic, "workspace").unwrap();
        let hits = idx.search_fts("Lynn Dock review style", 10).unwrap();
        assert!(
            hits.is_empty(),
            "AND FTS must not return Dock-only notes for multi-term query; hits={hits:?}"
        );
    }

    /// 两节、各自超过半个块上限，切成两块；`use_tool` `tool_batch` 在前一块，`item` 在后一块。
    fn two_chunk_note() -> String {
        let filler = "alpha bravo charlie delta echo foxtrot golf hotel india juliet\n".repeat(14);
        format!(
            "# 批量调用\n\n## Calls\n\nuse_tool wraps one call; tool_batch runs several.\n\n{filler}\n\
             ## Shape\n\nEach item carries a name and arguments.\n\n{filler}"
        )
    }

    /// 回归：多个词要求落在同一块里。词分在一篇笔记的不同块，多加一个词就零结果。
    #[test]
    fn fts_terms_may_spread_across_chunks_of_one_note() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-spread"));
        root.ensure_layout().unwrap();
        let spread = root.workspace.topics.join("batch.md");
        std::fs::write(&spread, two_chunk_note()).unwrap();
        // 只有前两个词：多加的词不在这篇，照样不该回。
        let partial = root.workspace.topics.join("partial.md");
        std::fs::write(
            &partial,
            "## Calls\n\nuse_tool and tool_batch are both tools.\n",
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        assert!(idx.reindex_file(&spread, "workspace").unwrap().added >= 2);
        idx.reindex_file(&partial, "workspace").unwrap();

        assert!(!idx
            .search_fts("use_tool tool_batch", 10)
            .unwrap()
            .is_empty());
        let hits = idx.search_fts("use_tool tool_batch item", 10).unwrap();
        assert!(!hits.is_empty(), "词分在同一篇的不同块也要命中");
        for hit in &hits {
            let chunk = idx.get_chunk(&hit.chunk_id).unwrap().unwrap();
            assert_eq!(Path::new(&chunk.path), spread, "缺词的笔记不该回：{hits:?}");
        }
    }

    /// 中文词按二元组拆开后同属一个词，不能拆到不同的块里各凑一半。
    #[test]
    fn fts_cjk_keyword_stays_within_one_chunk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-cjk-unit"));
        root.ensure_layout().unwrap();
        let filler = "alpha bravo charlie delta echo foxtrot golf hotel india juliet\n".repeat(14);
        // 「智能」「授权」分在两块，没有哪一块写着「智能授权」。
        let topic = root.workspace.topics.join("split.md");
        std::fs::write(
            &topic,
            format!("## 一\n\n智能体\n\n{filler}\n## 二\n\n授权码\n\n{filler}"),
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        assert!(idx.reindex_file(&topic, "workspace").unwrap().added >= 2);
        assert!(idx.search_fts("智能授权", 10).unwrap().is_empty());
        assert!(idx.search_fts("智能授权 alpha", 10).unwrap().is_empty());
    }

    /// Regression: a Chinese keyword could not match inside a longer CJK run.
    ///
    /// Without CJK segmentation, `语言偏好` is one FTS token and a query for
    /// `底栏` alone returned nothing.
    #[test]
    fn fts_finds_chinese_keyword_inside_cjk_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-cjk"));
        root.ensure_layout().unwrap();
        let topic = root.workspace.topics.join("cjk.md");
        std::fs::write(
            &topic,
            "## 偏好\n\n语言偏好：用户可见文案用中文，底栏短 hint 保持英文。\n",
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&topic, "workspace").unwrap();

        for needle in ["底栏", "偏好", "语言"] {
            let hits = idx.search_fts(needle, 5).unwrap();
            assert!(
                !hits.is_empty(),
                "Chinese keyword {needle:?} must recall; hits={hits:?}"
            );
        }
    }

    /// Regression: every keyword of a multi-word Chinese query had to appear,
    /// and each failed to match because CJK runs were not segmented.
    #[test]
    fn fts_multi_word_chinese_query_recalls() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-cjk-multi"));
        root.ensure_layout().unwrap();
        let topic = root.workspace.topics.join("cjk-multi.md");
        std::fs::write(&topic, "## 构建\n\n安装应用并注册能力，然后调度分发。\n").unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&topic, "workspace").unwrap();

        let hits = idx.search_fts("安装 应用 注册 能力", 5).unwrap();
        assert!(
            !hits.is_empty(),
            "multi-word Chinese query must recall; hits={hits:?}"
        );
    }

    /// `dock.1` and `agent/pre-step` are FTS5 syntax characters. A bare MATCH
    /// raised a syntax error; they must now match as phrases.
    #[test]
    fn fts_matches_terms_with_fts_syntax_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-dotted"));
        root.ensure_layout().unwrap();
        let topic = root.workspace.topics.join("dotted.md");
        std::fs::write(
            &topic,
            "## 协议\n\n宿主页 SDK 用 dock.1 协议，走 agent/pre-step 钩子。\n",
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&topic, "workspace").unwrap();

        for needle in ["dock.1", "agent/pre-step"] {
            let hits = idx.search_fts(needle, 5).unwrap();
            assert!(
                !hits.is_empty(),
                "term {needle:?} must recall instead of erroring; hits={hits:?}"
            );
        }
    }

    /// A Chinese keyword shared by two notes must not leak into unrelated ones.
    #[test]
    fn fts_chinese_keyword_stays_precise() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-cjk-precise"));
        root.ensure_layout().unwrap();
        std::fs::write(
            root.workspace.topics.join("a.md"),
            "## A\n\n语言偏好与底栏文案\n",
        )
        .unwrap();
        std::fs::write(
            root.workspace.topics.join("b.md"),
            "## B\n\n数据库迁移与回滚策略\n",
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_tree(&root).unwrap();

        let hits = idx.search_fts("底栏", 5).unwrap();
        assert!(!hits.is_empty(), "底栏 must recall; hits={hits:?}");
        for hit in &hits {
            let chunk = idx.get_chunk(&hit.chunk_id).unwrap().unwrap();
            assert!(
                chunk.text.contains('底'),
                "底栏 query must not return unrelated note; got {:?}",
                chunk.text
            );
        }
    }

    /// Regression: contentless FTS delete must pass the same `fts_text` tokens
    /// that insert used. Otherwise a rewrite that drops a CJK keyword (or a
    /// `delete_path`) leaves stale bigrams in `chunks_fts`, so MATCH still hits.
    #[test]
    fn cjk_rewrite_and_delete_path_drop_stale_fts_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/fts-cjk-stale"));
        root.ensure_layout().unwrap();
        let topic = root.workspace.topics.join("cjk-stale.md");
        std::fs::write(
            &topic,
            "## 偏好\n\n语言偏好：用户可见文案用中文，底栏短 hint 保持英文。\n",
        )
        .unwrap();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&topic, "workspace").unwrap();
        assert!(
            !idx.search_fts("底栏", 5).unwrap().is_empty(),
            "indexed note must recall 底栏"
        );

        // Rewrite removes the keyword; reindex must delete the old FTS row with
        // the same normalized text that was inserted.
        std::fs::write(
            &topic,
            "## 偏好\n\n语言偏好：用户可见文案用中文，短 hint 保持英文。\n",
        )
        .unwrap();
        idx.reindex_file(&topic, "workspace").unwrap();
        let after_rewrite = idx.search_fts("底栏", 5).unwrap();
        assert!(
            after_rewrite.is_empty(),
            "rewrite without 底栏 must not MATCH; hits={after_rewrite:?}"
        );
        assert!(
            !idx.search_fts("偏好", 5).unwrap().is_empty(),
            "remaining CJK terms must still recall"
        );

        idx.delete_path(&topic).unwrap();
        let after_delete = idx.search_fts("偏好", 5).unwrap();
        assert!(
            after_delete.is_empty(),
            "delete_path must clear FTS tokens; hits={after_delete:?}"
        );
    }

    /// flush / remember / 监听同步都不带维度开索引。库里已经按别的维度（如 1536）存了向量时，
    /// 不能因为这一次没带维度就按默认的 1024 把向量表重建掉。
    #[test]
    fn reopening_without_dimensions_keeps_stored_embeddings() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("search.sqlite");
        {
            let mut idx = MemoryIndex::open_or_create_with_dimensions(&db, 8).unwrap();
            if !idx.vec_available() {
                eprintln!("skipping: sqlite-vec not available");
                return;
            }
            idx.reindex_content(Path::new("/m/a.md"), "global", "# a\n\nhello vectors")
                .unwrap();
            let (id, _) = idx.chunks_without_embeddings().unwrap().pop().unwrap();
            idx.upsert_embedding(&id, &[0.25; 8]).unwrap();
            assert!(idx.chunks_without_embeddings().unwrap().is_empty());
        }
        let idx = MemoryIndex::open_or_create(&db).unwrap();
        assert_eq!(idx.embedding_dimensions(), 8);
        assert!(
            idx.chunks_without_embeddings().unwrap().is_empty(),
            "不带维度重开把已有的向量清掉了"
        );
        // 明确给了别的维度（换了嵌入模型）才重建。
        drop(idx);
        let idx = MemoryIndex::open_or_create_with_dimensions(&db, 4).unwrap();
        assert_eq!(idx.chunks_without_embeddings().unwrap().len(), 1);
    }

    /// 别的连接正拿着锁时不带维度开索引：一时读不到库里记的维度，不能就按默认维度把向量表重建掉。
    /// 要等锁放开、读到真实维度（和打开索引的那条连接同一个 busy_timeout）。
    #[test]
    fn reopening_while_locked_keeps_stored_embeddings() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("search.sqlite");
        {
            let mut idx = MemoryIndex::open_or_create_with_dimensions(&db, 8).unwrap();
            if !idx.vec_available() {
                eprintln!("skipping: sqlite-vec not available");
                return;
            }
            idx.reindex_content(Path::new("/m/a.md"), "global", "# a\n\nhello vectors")
                .unwrap();
            let (id, _) = idx.chunks_without_embeddings().unwrap().pop().unwrap();
            idx.upsert_embedding(&id, &[0.25; 8]).unwrap();
        }
        // 另一条连接独占整个库（WAL 下也挡住读），300ms 后放开。
        let holder = Connection::open(&db).unwrap();
        holder
            .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            holder.execute_batch("COMMIT;").unwrap();
            drop(holder);
        });
        let idx = MemoryIndex::open_or_create(&db).unwrap();
        release.join().unwrap();
        assert_eq!(idx.embedding_dimensions(), 8);
        assert!(
            idx.chunks_without_embeddings().unwrap().is_empty(),
            "锁着的时候读不到维度，按默认维度把向量表重建了"
        );
    }

    /// 旧库（没有 frontmatter 那几列）打开时补列，不重建、不丢向量。
    #[test]
    fn an_old_index_gains_the_record_columns_without_a_rebuild() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("search.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta VALUES ('schema_version', '1'), ('embedding_dimensions', '1024');
                 CREATE TABLE chunks (rowid INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL,
                   path TEXT NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
                   text TEXT NOT NULL, hash TEXT NOT NULL, source TEXT NOT NULL,
                   created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO chunks (id, path, start_line, end_line, text, hash, source, created_at, updated_at)
                   VALUES ('old:0', '/x/old.md', 0, 1, 'kept', 'h', 'global', 0, 0);",
            )
            .unwrap();
        }
        let idx = MemoryIndex::open_or_create(&db_path).unwrap();
        let chunk = idx.get_chunk("old:0").unwrap().expect("旧条目还在");
        assert_eq!(
            (chunk.kind.as_str(), chunk.status.as_str()),
            ("fact", "open")
        );
    }
}
