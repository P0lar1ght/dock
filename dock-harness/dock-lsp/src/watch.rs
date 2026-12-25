//! 一段会话对一台语言服务器的账：它已经知道哪些错，这次又多出来哪些。
//!
//! 只有纯逻辑，不碰服务器（那在 [`crate::track`]）。规则：
//!
//! - **改之前就有的不算**：一个文件头一回见到时，把它当时的错记成底；
//! - **报过的不再报**：每次取完，眼下有的就都算「知道了」；修好了再犯，重新报；
//! - **挪了行不算新的**：上面加了几行，后面的错误跟着下移，按内容认得出来。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// 一条错误。行列从 1 起。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub line: u32,
    pub column: u32,
    pub message: String,
    /// 谁说的（`rustc`、`typescript`…），服务器不一定给。
    pub source: Option<String>,
}

/// 文件 → 眼下的错误。没有这个键 = 服务器还没说（或收回了），不是「没有错」。
pub type Errors = BTreeMap<PathBuf, Vec<Problem>>;

#[derive(Debug, Default)]
pub struct EditWatch {
    known: HashMap<PathBuf, Vec<Problem>>,
    /// 改过、新内容已经送给服务器、它还没说完的文件。
    due: HashSet<PathBuf>,
}

impl EditWatch {
    /// 记底：头一回见到的文件，眼下的错都是本来就有的。
    pub fn base(&mut self, now: &Errors) {
        for (path, items) in now {
            self.known
                .entry(path.clone())
                .or_insert_with(|| items.clone());
        }
    }

    /// 这次新建的文件：里面的错全是新的。
    pub fn created(&mut self, path: &Path) {
        self.known.entry(path.to_path_buf()).or_default();
    }

    pub fn sent(&mut self, path: &Path) {
        self.due.insert(path.to_path_buf());
    }

    pub fn due(&self) -> &HashSet<PathBuf> {
        &self.due
    }

    /// 服务器对它的新内容说完了，之后不用再盯着。
    pub fn answered(&mut self, path: &Path) {
        self.due.remove(path);
    }

    /// 取多出来的错误，并记成「知道了」。`all` 连没改的文件一起看，否则只看刚改的。没有底的
    /// 文件是服务器自己提起来的（Go、Java 看整个项目），之前没提就是没有错。
    pub fn take(&mut self, now: &Errors, all: bool) -> Vec<(PathBuf, Vec<Problem>)> {
        let mut out = Vec::new();
        for (path, items) in now {
            if !all && !self.due.contains(path) {
                continue;
            }
            let known = self.known.get(path).map(Vec::as_slice);
            let fresh = subtract(items, known.unwrap_or_default());
            self.known.insert(path.clone(), items.clone());
            if !fresh.is_empty() {
                out.push((path.clone(), fresh));
            }
        }
        out
    }
}

/// `now` 里 `known` 没有的。同一行同一句先抵掉，剩下的再按内容抵（整体挪了行）。
fn subtract(now: &[Problem], known: &[Problem]) -> Vec<Problem> {
    let mut known: Vec<&Problem> = known.iter().collect();
    let mut rest: Vec<&Problem> = now.iter().collect();
    for same_line in [true, false] {
        rest.retain(|p| {
            let hit = known
                .iter()
                .position(|k| k.message == p.message && (!same_line || k.line == p.line));
            hit.map(|i| known.swap_remove(i)).is_none()
        });
    }
    rest.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: u32, message: &str) -> Problem {
        Problem {
            line,
            column: 1,
            message: message.into(),
            source: None,
        }
    }

    fn errors(files: &[(&str, &[(u32, &str)])]) -> Errors {
        files
            .iter()
            .map(|(f, items)| {
                (
                    PathBuf::from(f),
                    items.iter().map(|(l, m)| p(*l, m)).collect(),
                )
            })
            .collect()
    }

    fn lines(out: Vec<(PathBuf, Vec<Problem>)>) -> Vec<String> {
        out.into_iter()
            .flat_map(|(f, items)| {
                items
                    .into_iter()
                    .map(move |p| format!("{}:{} {}", f.display(), p.line, p.message))
            })
            .collect()
    }

    #[test]
    fn only_what_the_edit_added_is_reported_and_only_once() {
        let mut w = EditWatch::default();
        w.base(&errors(&[("a", &[(3, "旧错")])]));
        w.sent(Path::new("a"));
        // 上面加了两行，旧错跟着下移；第 9 行是新的。
        let now = errors(&[("a", &[(5, "旧错"), (9, "新错")])]);
        assert_eq!(lines(w.take(&now, false)), ["a:9 新错"]);
        w.sent(Path::new("a"));
        assert!(w.take(&now, true).is_empty(), "报过的不再报");
        // 修好再犯，重新报。
        w.sent(Path::new("a"));
        assert!(w.take(&errors(&[("a", &[])]), false).is_empty());
        w.sent(Path::new("a"));
        assert_eq!(lines(w.take(&now, false)).len(), 2);
    }

    /// 同一句多了一处：只报多出来的那一处。
    #[test]
    fn one_more_of_the_same_message_is_one_new_problem() {
        let mut w = EditWatch::default();
        w.base(&errors(&[("a", &[(1, "x"), (2, "x")])]));
        w.sent(Path::new("a"));
        let now = errors(&[("a", &[(1, "x"), (2, "x"), (8, "x")])]);
        assert_eq!(lines(w.take(&now, false)), ["a:8 x"]);
    }

    #[test]
    fn other_files_wait_for_the_full_look() {
        let mut w = EditWatch::default();
        w.base(&errors(&[("a", &[]), ("b", &[])]));
        w.sent(Path::new("a"));
        let now = errors(&[("a", &[]), ("b", &[(4, "少一个参数")])]);
        assert!(w.take(&now, false).is_empty(), "b 不是刚改的");
        assert_eq!(lines(w.take(&now, true)), ["b:4 少一个参数"]);
        assert!(w.take(&now, true).is_empty());
    }

    /// 服务器还没说完：先把有的报了，文件留着，晚到的下次照样报。
    #[test]
    fn an_unanswered_file_is_looked_at_again() {
        let mut w = EditWatch::default();
        w.base(&errors(&[("a", &[])]));
        w.sent(Path::new("a"));
        let first = errors(&[("a", &[(1, "语法")])]);
        assert_eq!(lines(w.take(&first, false)), ["a:1 语法"]);
        let later = errors(&[("a", &[(1, "语法"), (2, "类型")])]);
        assert_eq!(lines(w.take(&later, false)), ["a:2 类型"]);
        // 服务器没提到的文件（收回了、还在算）不当成「没有错」。
        assert!(w.take(&errors(&[]), false).is_empty());
        assert!(w.take(&later, false).is_empty(), "还是那两条");
        w.answered(Path::new("a"));
        assert!(w.take(&errors(&[("a", &[(9, "别的")])]), false).is_empty());
    }

    /// 底只记一次；新建的文件没有底，里面的错都算；服务器自己提起的没见过的文件也算。
    #[test]
    fn a_base_is_taken_once_and_new_files_have_none() {
        let mut w = EditWatch::default();
        w.base(&errors(&[("a", &[(1, "旧错")])]));
        w.base(&errors(&[("a", &[(1, "旧错"), (2, "这次的")])]));
        w.created(Path::new("new"));
        w.sent(Path::new("a"));
        w.sent(Path::new("new"));
        let now = errors(&[
            ("a", &[(1, "旧错"), (2, "这次的")]),
            ("new", &[(3, "y")]),
            ("volunteered", &[(4, "z")]),
        ]);
        assert_eq!(lines(w.take(&now, false)), ["a:2 这次的", "new:3 y"]);
        assert_eq!(lines(w.take(&now, true)), ["volunteered:4 z"]);
    }
}
