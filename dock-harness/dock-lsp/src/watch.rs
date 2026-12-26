//! 一段会话对一台语言服务器的账：它已经知道哪些错，这次又多出来哪些。
//!
//! 只有纯逻辑，不碰服务器（那在 [`crate::track`]）。规则：
//!
//! - **改之前就有的不算**：一个文件头一回见到时，把它当时的错记成底；
//! - **报过的不再报**：每次取完，眼下有的就都算「知道了」；修好了再犯，重新报；
//! - **挪了行不算新的**：上面加了几行，后面的错误跟着下移，按内容认得出来。
//!
//! 有的文件头一回见到时已经改过别的东西了（改完才读到它、查询时打开它），那时的错分不清是本来
//! 就有还是刚牵连出来的。看线索：出错那一行提到了改动过的名字，算这次的；没提到，当它本来就有。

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
    /// 改过东西了。
    started: bool,
    /// 改动过的行里出现过的名字。
    touched: HashSet<String>,
}

impl EditWatch {
    /// 要送新内容了，先记底。`editing` 是这次要改的文件（服务器手里是改之前的内容），`open` 是
    /// 开着的全部，`line` 取某个文件的某一行。
    pub fn before_edit(
        &mut self,
        now: &Errors,
        editing: &[PathBuf],
        open: &HashSet<PathBuf>,
        line: impl Fn(&Path, u32) -> Option<String>,
    ) {
        // 头一次改之前，服务器说过的全是本来就有的。
        let first = !std::mem::replace(&mut self.started, true);
        for (path, items) in now {
            if first || editing.contains(path) {
                self.known
                    .entry(path.clone())
                    .or_insert_with(|| items.clone());
            } else if open.contains(path) {
                self.adopt(path, items, &line);
            }
            // 剩下的是没打开、服务器自己提起来的：之前没提，是改出来的，留给收尾时报。
        }
    }

    /// 头一回见到这个文件时已经改过别的东西了：和改动有关的错留着报，别的记进底。
    pub fn adopt(
        &mut self,
        path: &Path,
        items: &[Problem],
        line: impl Fn(&Path, u32) -> Option<String>,
    ) {
        if self.known.contains_key(path) {
            return;
        }
        let ours = |p: &Problem| {
            line(path, p.line).is_some_and(|text| names(&text).any(|n| self.touched.contains(n)))
        };
        let old = items.iter().filter(|p| !ours(p)).cloned().collect();
        self.known.insert(path.to_path_buf(), old);
    }

    /// 一个文件从 `before` 改成了 `after`：记下动过的行里的名字。
    pub fn changed(&mut self, before: &str, after: &str) {
        for (text, other) in [(before, after), (after, before)] {
            let other: HashSet<&str> = other.lines().map(str::trim).collect();
            let moved = text.lines().filter(|line| !other.contains(line.trim()));
            self.touched
                .extend(moved.flat_map(names).map(str::to_string));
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

/// 一行代码里的名字：不要太短的和各语言通用的词，那些对不上什么。
fn names(line: &str) -> impl Iterator<Item = &str> {
    const COMMON: &[&str] = &[
        "abstract",
        "and",
        "any",
        "as",
        "async",
        "await",
        "bool",
        "boolean",
        "break",
        "byte",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "continue",
        "crate",
        "def",
        "default",
        "double",
        "dyn",
        "elif",
        "else",
        "end",
        "enum",
        "Err",
        "export",
        "extends",
        "false",
        "final",
        "float",
        "for",
        "from",
        "func",
        "function",
        "if",
        "impl",
        "implements",
        "import",
        "int",
        "interface",
        "let",
        "long",
        "loop",
        "match",
        "mod",
        "mut",
        "new",
        "nil",
        "none",
        "None",
        "not",
        "null",
        "number",
        "object",
        "Option",
        "package",
        "private",
        "protected",
        "pub",
        "public",
        "raise",
        "ref",
        "require",
        "Result",
        "return",
        "self",
        "Self",
        "Some",
        "static",
        "str",
        "string",
        "String",
        "struct",
        "super",
        "switch",
        "then",
        "this",
        "throw",
        "trait",
        "true",
        "try",
        "type",
        "undefined",
        "unknown",
        "unsafe",
        "use",
        "usize",
        "var",
        "Vec",
        "void",
        "where",
        "while",
        "with",
    ];
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.chars().count() >= 3 && !w.starts_with(|c: char| c.is_ascii_digit()))
        .filter(|w| !COMMON.contains(w))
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

    /// 头一次改 `a`、`new` 之前记底。
    fn first(w: &mut EditWatch, now: &Errors) {
        w.before_edit(now, &["a".into(), "new".into()], &HashSet::new(), |_, _| {
            None
        });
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
        first(&mut w, &errors(&[("a", &[(3, "旧错")])]));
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
        first(&mut w, &errors(&[("a", &[(1, "x"), (2, "x")])]));
        w.sent(Path::new("a"));
        let now = errors(&[("a", &[(1, "x"), (2, "x"), (8, "x")])]);
        assert_eq!(lines(w.take(&now, false)), ["a:8 x"]);
    }

    #[test]
    fn other_files_wait_for_the_full_look() {
        let mut w = EditWatch::default();
        first(&mut w, &errors(&[("a", &[]), ("b", &[])]));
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
        first(&mut w, &errors(&[("a", &[])]));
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
        first(&mut w, &errors(&[("a", &[(1, "旧错")])]));
        first(&mut w, &errors(&[("a", &[(1, "旧错"), (2, "这次的")])]));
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

    /// 改过东西之后才见到的文件：出错那行提到刚改过的名字才算这次的，别的当它本来就有。
    #[test]
    fn a_file_met_after_an_edit_is_judged_by_what_was_changed() {
        let mut w = EditWatch::default();
        first(&mut w, &errors(&[("a", &[])]));
        w.changed(
            "fn keep() {}\npub fn area(w: u32) -> u32 {",
            "fn keep() {}\npub fn area(w: u32, unit: Unit) -> u32 {",
        );
        let text = |_: &Path, line: u32| {
            let lines = ["return area(3)", "describe('x', () => {})", "return keep()"];
            lines.get(line as usize - 1).map(|l| l.to_string())
        };
        let late = errors(&[(
            "late",
            &[(1, "少一个参数"), (2, "没有 describe"), (3, "别的")],
        )]);
        w.adopt(Path::new("late"), &late[Path::new("late")], text);
        assert!(
            w.take(&late, false).is_empty(),
            "不是刚改的文件，这一步不说"
        );
        assert_eq!(lines(w.take(&late, true)), ["late:1 少一个参数"]);
        assert!(w.take(&late, true).is_empty(), "只说一次");
    }

    /// 连改两次：第一次牵连出来的错，不能在第二次记底时被当成本来就有。没打开的文件（服务器
    /// 自己提起来的）和开着的都一样。
    #[test]
    fn a_second_edit_does_not_swallow_what_the_first_one_broke() {
        let mut w = EditWatch::default();
        first(&mut w, &errors(&[("a", &[])]));
        w.changed("DEF add", "DEF add2");
        let now = errors(&[("open", &[(1, "x")]), ("volunteered", &[(1, "y")])]);
        let open = HashSet::from([PathBuf::from("open"), PathBuf::from("a")]);
        w.before_edit(&now, &["a".into()], &open, |_, _| Some("USE add".into()));
        assert_eq!(lines(w.take(&now, true)), ["open:1 x", "volunteered:1 y"]);
    }
}
