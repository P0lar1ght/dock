//! Scan Dock skill directories and parse SKILL.md frontmatter.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

pub const MAX_NAME_LEN: usize = 64;
pub const MAX_DESCRIPTION_LEN: usize = 1024;
pub const MAX_WALK_DEPTH: usize = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum SkillScope {
    /// 编译期嵌入、启动时物化到 `$DOCK_HOME/bundled/skills/`（最低优先级）
    Builtin,
    /// `{cwd}/skills/`
    Bundled,
    /// `~/.dock/skills/`
    User,
    /// `{cwd}/.agents/skills/`
    Agents,
    /// `{cwd}/.dock/skills/` (wins on name collision)
    Project,
}

impl SkillScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Builtin => "内置",
            Self::Bundled => "仓库",
            Self::User => "用户",
            Self::Agents => "agents",
            Self::Project => "项目",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub when_to_use: Option<String>,
    /// Agent Skills 规范的可选 `license`：许可名，或指向同目录的许可文件。
    pub license: Option<String>,
    pub paths: Option<Vec<String>>,
    pub user_invocable: bool,
    pub disable_model_invocation: bool,
    /// 用户敲斜杠时的别名（`aliases: [dock]` → `/dock` 等同 `/<name>`）。只管用户入口：
    /// 技能目录和 `skill` 工具仍按 `name` 列、按 `name`（或别名）加载。名字规则同 `name`。
    pub aliases: Vec<String>,
    pub path: PathBuf,
    pub dir: PathBuf,
    pub scope: SkillScope,
}

impl SkillInfo {
    /// Workspace- or home-relative path for model-facing listings.
    ///
    /// Deliberately not named `listing_path`: that is the
    /// [`ListEntry`](crate::prompt::listing::ListEntry) trait method in
    /// `skills/listing.rs`, and its impl delegates here. Same-named inherent +
    /// trait methods resolve to the inherent one, so a future rename here
    /// would silently turn that delegation into infinite recursion.
    pub fn display_path(&self) -> String {
        match self.scope {
            SkillScope::Builtin => format!("bundled/skills/{}/SKILL.md", self.name),
            SkillScope::Bundled => format!("skills/{}/SKILL.md", self.name),
            SkillScope::User => format!("~/.dock/skills/{}/SKILL.md", self.name),
            SkillScope::Agents => format!(".agents/skills/{}/SKILL.md", self.name),
            SkillScope::Project => format!(".dock/skills/{}/SKILL.md", self.name),
        }
    }
}

/// 在 `cwd` 这个项目目录看得到的技能（内置 + 用户级 + 这个目录的三层）。
pub fn scan_all_at(cwd: &Path) -> Vec<SkillInfo> {
    let mut map = IndexMap::new();
    for layer in scan_layers(cwd) {
        merge_scope(&mut map, layer);
    }
    map.into_values().collect()
}

/// 各层原样（低优先级在前）。内置最先合并：同名技能被任何更高层覆盖（对齐
/// Grok bundled 语义）。
fn scan_layers(cwd: &Path) -> Vec<Vec<SkillInfo>> {
    vec![
        scan_dir(&materialize_bundled(), SkillScope::Builtin),
        scan_dir(&cwd.join("skills"), SkillScope::Bundled),
        scan_dir(
            &dock_base::config::dock_home().join("skills"),
            SkillScope::User,
        ),
        scan_dir(&cwd.join(".agents").join("skills"), SkillScope::Agents),
        scan_dir(&cwd.join(".dock").join("skills"), SkillScope::Project),
    ]
}

/// 设置页用：每一层发现的技能都列出来，被更高层同名技能遮住的标 `true`。
pub fn scan_all_with_shadowed(cwd: &Path) -> Vec<(SkillInfo, bool)> {
    let layers = scan_layers(cwd);
    let mut winner: std::collections::HashMap<String, (usize, usize)> = Default::default();
    for (li, layer) in layers.iter().enumerate() {
        for (si, skill) in layer.iter().enumerate() {
            winner.insert(skill.name.clone(), (li, si));
        }
    }
    let mut out = Vec::new();
    for (li, layer) in layers.into_iter().enumerate() {
        for (si, skill) in layer.into_iter().enumerate() {
            let shadowed = winner.get(&skill.name) != Some(&(li, si));
            out.push((skill, shadowed));
        }
    }
    out
}

/// 把编译期嵌入的内置技能物化到 `$DOCK_HOME/bundled/skills/`，返回缓存目录。
/// 已存在的文件不覆盖（用户可以直接改缓存；同名技能本就被更高层覆盖）。
fn materialize_bundled() -> PathBuf {
    let root = dock_base::config::dock_home()
        .join("bundled")
        .join("skills");
    let files = crate::tools::skills::builtin::BUILTIN_FILES;
    for (rel, content) in files {
        let path = root.join(rel);
        // 缓存跟着二进制走：升级后内容变了就重写，不能「有就跳过」——那样旧版
        // 正文会一直盖在新二进制上。
        if std::fs::read(&path).is_ok_and(|old| old == content.as_bytes()) {
            continue;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, content);
    }
    // 表里没有的是旧版留下的（改名、拆分、下线的技能），删掉以免还被发现 / 列出。
    prune_bundled(&root, &root, files);
    root
}

fn prune_bundled(root: &Path, dir: &Path, files: &[(&str, &str)]) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_bundled(root, &path, files);
            let _ = std::fs::remove_dir(&path); // 只删空目录
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !files.iter().any(|(r, _)| *r == rel) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn merge_scope(map: &mut IndexMap<String, SkillInfo>, skills: Vec<SkillInfo>) {
    for skill in skills {
        map.insert(skill.name.clone(), skill);
    }
}

pub fn scan_dir(dir: &Path, scope: SkillScope) -> Vec<SkillInfo> {
    find_skill_md_paths(dir)
        .into_iter()
        .filter_map(|path| parse_skill_file(&path, scope))
        .collect()
}

pub fn find_skill_md_paths(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let root = dir.join("SKILL.md");
    if root.is_file() {
        paths.push(root);
    }
    walk_for_skill_md(dir, &mut paths, 0);
    paths
}

fn walk_for_skill_md(dir: &Path, paths: &mut Vec<PathBuf>, depth: usize) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for path in dirs {
        let skill_md = path.join("SKILL.md");
        if skill_md.is_file() {
            paths.push(skill_md);
        }
        walk_for_skill_md(&path, paths, depth + 1);
    }
}

pub fn parse_skill_file(path: &Path, scope: SkillScope) -> Option<SkillInfo> {
    let raw = std::fs::read_to_string(path).ok()?;
    let dir = path.parent()?.to_path_buf();
    let fallback = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("skill")
        .to_string();
    let fm = parse_frontmatter(&raw);
    let mut name = fm
        .name
        .filter(|n| valid_skill_name(n))
        .unwrap_or_else(|| fallback.clone());
    if !valid_skill_name(&name) {
        name = fallback;
    }
    if !valid_skill_name(&name) {
        return None;
    }
    let mut description = fm.description.unwrap_or_default();
    if description.is_empty() {
        description = peek_description(&extract_skill_body(&raw)).unwrap_or_else(|| name.clone());
    }
    truncate_on_char(&mut description, MAX_DESCRIPTION_LEN);
    let mut aliases: Vec<String> = Vec::new();
    for alias in fm.aliases {
        if valid_skill_name(&alias) && alias != name && !aliases.contains(&alias) {
            aliases.push(alias);
        }
    }
    Some(SkillInfo {
        name,
        description,
        when_to_use: fm.when_to_use,
        license: fm.license,
        paths: fm.paths,
        user_invocable: fm.user_invocable,
        disable_model_invocation: fm.disable_model_invocation,
        aliases,
        path: path.to_path_buf(),
        dir,
        scope,
    })
}

struct Frontmatter {
    name: Option<String>,
    description: Option<String>,
    when_to_use: Option<String>,
    license: Option<String>,
    paths: Option<Vec<String>>,
    user_invocable: bool,
    disable_model_invocation: bool,
    aliases: Vec<String>,
}

fn parse_frontmatter(raw: &str) -> Frontmatter {
    let mut out = Frontmatter {
        name: None,
        description: None,
        when_to_use: None,
        license: None,
        paths: None,
        user_invocable: true,
        disable_model_invocation: false,
        aliases: Vec::new(),
    };
    let Some(yaml) = frontmatter_yaml(raw) else {
        return out;
    };
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(yaml) else {
        return out;
    };
    let Some(map) = value.as_mapping() else {
        return out;
    };
    out.name = scalar(map.get(yaml_key("name")));
    out.description = scalar(map.get(yaml_key("description")));
    out.when_to_use = scalar(map.get(yaml_key("when-to-use")))
        .or_else(|| scalar(map.get(yaml_key("when_to_use"))));
    out.license = scalar(map.get(yaml_key("license")));
    out.paths = string_list(map.get(yaml_key("paths")));
    if map.contains_key(yaml_key("user-invocable")) || map.contains_key(yaml_key("user_invocable"))
    {
        out.user_invocable = yaml_true(map.get(yaml_key("user-invocable")))
            || yaml_true(map.get(yaml_key("user_invocable")));
    }
    out.disable_model_invocation = yaml_true(map.get(yaml_key("disable-model-invocation")))
        || yaml_true(map.get(yaml_key("disable_model_invocation")));
    out.aliases = string_list(map.get(yaml_key("aliases"))).unwrap_or_default();
    out
}

fn yaml_key(s: &str) -> serde_yaml::Value {
    serde_yaml::Value::String(s.into())
}

fn scalar(value: Option<&serde_yaml::Value>) -> Option<String> {
    match value? {
        serde_yaml::Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        serde_yaml::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn yaml_true(value: Option<&serde_yaml::Value>) -> bool {
    matches!(value, Some(serde_yaml::Value::Bool(true)))
        || matches!(value, Some(serde_yaml::Value::String(s)) if s == "true")
}

fn string_list(value: Option<&serde_yaml::Value>) -> Option<Vec<String>> {
    match value? {
        serde_yaml::Value::String(s) => {
            let items: Vec<String> = s
                .split([',', '\n'])
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            (!items.is_empty()).then_some(items)
        }
        serde_yaml::Value::Sequence(seq) => {
            let items: Vec<String> = seq
                .iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            (!items.is_empty()).then_some(items)
        }
        _ => None,
    }
}

fn frontmatter_yaml(raw: &str) -> Option<&str> {
    let s = raw.trim_start_matches('\u{feff}').trim_start();
    let rest = s.strip_prefix("---")?;
    let rest = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

pub fn extract_skill_body(raw: &str) -> String {
    let s = raw.trim_start_matches('\u{feff}');
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(idx) = rest.find("\n---") {
            let after = &rest[idx + 4..];
            return after
                .trim_start_matches('\r')
                .trim_start_matches('\n')
                .to_string();
        }
    }
    s.to_string()
}

/// 截到不超过 `max` 字节的最后一个字符边界（`String::truncate` 截在多字节字符中间会 panic）。
fn truncate_on_char(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
}

fn peek_description(body: &str) -> Option<String> {
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut s = t.to_string();
        truncate_on_char(&mut s, MAX_DESCRIPTION_LEN);
        return Some(s);
    }
    None
}

/// Agent Skills 规范：1-64 字符，仅小写字母/数字/连字符，不得以连字符开头
/// 或结尾，不得有连续连字符。
pub fn valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if !(1..=MAX_NAME_LEN).contains(&bytes.len()) {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !bytes.starts_with(b"-")
        && !bytes.ends_with(b"-")
        && !name.contains("--")
}

pub fn apply_substitutions(body: &str, args: &str, skill_dir: &Path) -> String {
    let dir = skill_dir.display().to_string();
    body.replace("$ARGUMENTS", args)
        .replace("${ARGUMENTS}", args)
        .replace("$SKILL_DIR", &dir)
        .replace("${SKILL_DIR}", &dir)
}

pub fn path_near_skills(path: &Path) -> bool {
    path.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some("skills") | Some(".agents") | Some(".dock")
        )
    }) || path
        .to_string_lossy()
        .split(['/', '\\'])
        .any(|seg| seg == "skills")
}

pub fn extract_paths_from_tool(name: &str, arguments: &str, content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_json_paths(arguments, &mut out);
    for prefix in ["updated ", "created ", "wrote "] {
        if let Some(rest) = content.lines().next().and_then(|l| l.strip_prefix(prefix)) {
            if !rest.starts_with("Error") {
                out.push(PathBuf::from(rest.trim()));
            }
        }
    }
    if matches!(name, "list_dir" | "glob" | "grep" | "read_file") {
        for line in content.lines().take(80) {
            let line = line.trim();
            if line.is_empty() || line.starts_with("Error") {
                continue;
            }
            let candidate = line.split(':').next().unwrap_or(line);
            if candidate.contains("SKILL.md") || path_near_skills(Path::new(candidate)) {
                out.push(PathBuf::from(candidate));
            }
        }
    }
    out.into_iter()
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

fn collect_json_paths(raw: &str, out: &mut Vec<PathBuf>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
        return;
    };
    walk_json_strings(&v, out);
}

fn walk_json_strings(v: &serde_json::Value, out: &mut Vec<PathBuf>) {
    match v {
        serde_json::Value::String(s) if !s.is_empty() => out.push(PathBuf::from(s)),
        serde_json::Value::Array(items) => {
            for item in items {
                walk_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                walk_json_strings(val, out);
            }
        }
        _ => {}
    }
}

pub fn paths_gate_match(patterns: &[String], touched: &[PathBuf]) -> bool {
    touched.iter().any(|path| {
        let display = path.to_string_lossy();
        patterns.iter().any(|pat| globish_match(pat, &display))
    })
}

/// gitignore 风格的受限 glob，支持 `*`（单段内任意）、`**`（跨任意段，可为零段）、
/// `?`（单个非 `/` 字符）。
/// - 不含 `/` 的模式：按路径段名匹配（文件名或目录名，目录即其下任意文件）。
/// - 含 `/` 的模式：按段比对，但从**每个段边界**都试一次 —— 触碰路径常是
///   绝对路径，从段边界起试才能让 `docs/**` 命中 `/abs/cwd/docs/a.md`。
///   这是有意放宽，不是 gitignore 的严格 anchored 语义（`src/*.rs` 也会命中
///   `/other/src/main.rs`）。
fn globish_match(pattern: &str, path: &str) -> bool {
    let pat = pattern.trim().trim_start_matches("./");
    if pat.is_empty() {
        return false;
    }
    let pat = pat.trim_end_matches('/');
    let path = path.trim_start_matches("./");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return false;
    }
    if !pat.contains('/') {
        // 文件/目录名（可含通配）：匹配任意层级的单段。
        return segs.iter().any(|s| match_segment(pat, s));
    }
    let pat_segs: Vec<&str> = pat.split('/').filter(|s| !s.is_empty()).collect();
    (0..segs.len()).any(|i| match_segments(&pat_segs, &segs[i..]))
}

fn match_segments(pat: &[&str], segs: &[&str]) -> bool {
    match pat.split_first() {
        None => segs.is_empty(),
        Some((p, rest)) if *p == "**" => (0..=segs.len()).any(|i| match_segments(rest, &segs[i..])),
        Some((p, rest)) => match segs.split_first() {
            Some((s, srest)) => match_segment(p, s) && match_segments(rest, srest),
            None => false,
        },
    }
}

/// 单段内通配：`*` 任意（可空）、`?` 单字符。
fn match_segment(pat: &str, seg: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let s: Vec<char> = seg.chars().collect();
    fn go(p: &[char], s: &[char]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some(('?', rest)) => !s.is_empty() && go(rest, &s[1..]),
            Some(('*', rest)) => (0..=s.len()).any(|i| go(rest, &s[i..])),
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    go(&p, &s)
}

#[cfg(test)]
mod tests {
    /// 描述按字节截到上限：截点落在一个汉字中间时，`String::truncate` 会 panic，整个
    /// 技能目录就扫不出来。截到字符边界。
    #[test]
    fn a_long_chinese_description_is_cut_on_a_char_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("long");
        std::fs::create_dir_all(&skill).unwrap();
        // 2 个 ASCII 打头，让 1024 落在三字节汉字的中间。
        let desc = format!("ab{}", "汉".repeat(400));
        std::fs::write(
            skill.join("SKILL.md"),
            format!("---\nname: long\ndescription: {desc}\n---\nbody\n"),
        )
        .unwrap();
        let parsed = super::parse_skill_file(&skill.join("SKILL.md"), super::SkillScope::Project)
            .expect("parses");
        assert!(parsed.description.len() <= super::MAX_DESCRIPTION_LEN);
        assert!(parsed.description.starts_with("ab汉"));
    }

    use super::*;

    #[test]
    fn frontmatter_defaults_and_strict_bool() {
        let raw = "---\nname: commit\ndescription: Write commits.\n---\n# Body\n";
        let fm = parse_frontmatter(raw);
        assert_eq!(fm.name.as_deref(), Some("commit"));
        assert_eq!(fm.description.as_deref(), Some("Write commits."));
        assert!(fm.user_invocable);
        assert!(!fm.disable_model_invocation);
        let raw = "---\nname: x\ndescription: d\nuser-invocable: yes\n---\n";
        let fm = parse_frontmatter(raw);
        assert!(!fm.user_invocable, "only YAML true / \"true\" count");
        let raw = "---\nname: x\ndescription: d\nuser-invocable: false\ndisable-model-invocation: true\n---\n";
        let fm = parse_frontmatter(raw);
        assert!(!fm.user_invocable);
        assert!(fm.disable_model_invocation);
        let raw = "---\nname: y\ndescription: d\nuser-invocable: true\n---\n";
        let fm = parse_frontmatter(raw);
        assert!(fm.user_invocable);
    }

    #[test]
    fn extracts_body_after_frontmatter() {
        let raw = "---\nname: n\ndescription: d\n---\n\nHello $ARGUMENTS\n";
        assert_eq!(extract_skill_body(raw).trim(), "Hello $ARGUMENTS");
    }

    #[test]
    fn substitutions_fill_args_and_dir() {
        let got = apply_substitutions("x $ARGUMENTS ${SKILL_DIR}", "fix", Path::new("/tmp/s"));
        assert_eq!(got, "x fix /tmp/s");
    }

    #[test]
    fn extract_paths_from_write_file_content() {
        let paths = extract_paths_from_tool(
            "write_file",
            "",
            "created /tmp/.dock/skills/late-skill/SKILL.md",
        );
        assert!(paths.iter().any(|p| p.ends_with("SKILL.md")), "{paths:?}");
    }

    #[test]
    fn frontmatter_license_is_parsed() {
        let raw = "---\nname: mcp-builder\ndescription: d\nlicense: Complete terms in LICENSE.txt\n---\nBody.\n";
        assert_eq!(
            parse_frontmatter(raw).license.as_deref(),
            Some("Complete terms in LICENSE.txt")
        );
        let raw = "---\nname: x\ndescription: d\n---\n";
        assert_eq!(parse_frontmatter(raw).license, None);
    }

    /// 内置与仓库技能必须满足 Agent Skills 规范的最小要求：name 合法且与目录
    /// 同名、description 非空且不超 1024 字符。
    #[test]
    fn shipped_skills_conform_to_spec() {
        let _env = dock_base::test_env::scoped().home();
        for (rel, content) in crate::tools::skills::builtin::BUILTIN_FILES {
            if !rel.ends_with("SKILL.md") {
                continue;
            }
            assert_conforms(
                rel,
                rel.trim_end_matches("/SKILL.md")
                    .rsplit('/')
                    .next()
                    .unwrap(),
                content,
            );
        }

        // 加了附属文件（references/、examples/）却忘了登记进表，物化后就缺一块，
        // SKILL.md 指过去的路径读不到。
        let builtin_src =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/tools/skills/builtin");
        let mut on_disk = Vec::new();
        collect_files(&builtin_src, &builtin_src, &mut on_disk);
        for rel in on_disk {
            assert!(
                crate::tools::skills::builtin::BUILTIN_FILES
                    .iter()
                    .any(|(r, _)| *r == rel),
                "builtin/{rel} is not listed in BUILTIN_FILES"
            );
        }

        // crate 在 dock-harness/dock-spine/：往上两层是仓库根目录。
        let repo_skills = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .join("skills");
        let mut repo_checked = 0usize;
        for entry in std::fs::read_dir(&repo_skills)
            .into_iter()
            .flatten()
            .flatten()
        {
            let dir = entry.path();
            let skill_md = dir.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let raw = std::fs::read_to_string(&skill_md).unwrap();
            let dir_name = dir.file_name().unwrap().to_str().unwrap().to_string();
            assert_conforms(&dir_name, &dir_name, &raw);
            repo_checked += 1;
        }
        // cordis-plugin-development 已挪进内置，仓库里剩三份。
        assert!(
            repo_checked >= 3,
            "expected the three repo skills, got {repo_checked}"
        );
    }

    fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_files(root, &path, out);
            } else if path.file_name().is_none_or(|n| n != ".DS_Store") {
                let rel = path.strip_prefix(root).unwrap();
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }

    /// name 必须合法且与目录同名；description 必填且不超 1024 字符。
    /// 规范里 name 可选（缺省取目录名），所以只校验「写了就必须对」。
    fn assert_conforms(dir_name: &str, expected_name: &str, raw: &str) {
        let fm = parse_frontmatter(raw);
        if let Some(name) = fm.name {
            assert!(valid_skill_name(&name), "{dir_name}: invalid name {name}");
            assert_eq!(name, expected_name, "{dir_name}: name must match dir");
        }
        let desc = fm.description.unwrap_or_default();
        assert!(!desc.trim().is_empty(), "{dir_name}: missing description");
        assert!(
            desc.chars().count() <= MAX_DESCRIPTION_LEN,
            "{dir_name}: description over {MAX_DESCRIPTION_LEN} chars"
        );
    }

    #[test]
    fn skill_name_rules_follow_agent_skills_spec() {
        assert!(valid_skill_name("pdf-processing"));
        assert!(valid_skill_name("a"));
        assert!(!valid_skill_name("PDF"));
        assert!(!valid_skill_name("-pdf"));
        assert!(!valid_skill_name("pdf-"));
        assert!(!valid_skill_name("pdf--processing"));
        assert!(!valid_skill_name(""));
        assert!(!valid_skill_name(&"x".repeat(65)));
    }

    #[test]
    fn glob_star_does_not_cross_segments_or_suffixes() {
        // `*.rs` 无斜杠：按单段匹配、任意层级（gitignore 语义）。
        assert!(globish_match("*.rs", "main.rs"));
        assert!(globish_match("*.rs", "src/main.rs"));
        assert!(!globish_match("*.rs", "main.rsx"));
        // 单段内的 `*` 不跨 `/`：`src/*.rs` 不进孙子目录。
        assert!(globish_match("src/*.rs", "src/main.rs"));
        assert!(!globish_match("src/*.rs", "src/deep/main.rs"));
        assert!(globish_match("**/*.rs", "src/deep/main.rs"));
        assert!(globish_match("**/*.rs", "main.rs"), "** 可匹配零段");
    }

    #[test]
    fn glob_double_star_and_question() {
        assert!(globish_match("src/**/*.rs", "src/a/b.rs"));
        assert!(globish_match("src/**/*.rs", "src/b.rs"), "src/**/ 可为零段");
        assert!(!globish_match("src/**/*.rs", "lib/b.rs"));
        assert!(globish_match("test_?.py", "test_1.py"));
        assert!(!globish_match("test_?.py", "test_10.py"));
        assert!(
            globish_match("docs", "docs/guide.md"),
            "目录模式命中其下文件"
        );
        assert!(globish_match("docs", "docs"));
    }

    #[test]
    fn glob_literal_with_slash_anchors_from_segment_boundary() {
        assert!(globish_match("docs/guide.md", "/abs/cwd/docs/guide.md"));
        assert!(globish_match(
            ".dock/skills/x/SKILL.md",
            "repo/.dock/skills/x/SKILL.md"
        ));
        assert!(!globish_match("docs/guide.md", "/abs/cwd/other/guide.md"));
    }

    #[test]
    fn builtin_materializes_and_yields_lowest_priority() {
        let _env = dock_base::test_env::scoped().home();
        let root = materialize_bundled();
        for name in crate::tools::skills::builtin::builtin_skill_dirs() {
            assert!(root.join(name).join("SKILL.md").is_file(), "{name}");
        }
        // 幂等：再次物化不报错。
        let _ = materialize_bundled();
        // 升级：缓存里是旧版正文 / 旧版留下的文件，物化后要换成二进制里的这份。
        let stale = root.join("dock-harness").join("SKILL.md");
        std::fs::write(
            &stale,
            "---\nname: dock-harness\ndescription: old\n---\nold\n",
        )
        .unwrap();
        let leftover = root
            .join("dock-harness")
            .join("retired-dir")
            .join("gone.md");
        std::fs::create_dir_all(leftover.parent().unwrap()).unwrap();
        std::fs::write(&leftover, "old").unwrap();
        let retired = root.join("retired-skill").join("SKILL.md");
        std::fs::create_dir_all(retired.parent().unwrap()).unwrap();
        std::fs::write(&retired, "---\nname: retired-skill\ndescription: x\n---\n").unwrap();
        let _ = materialize_bundled();
        let shipped = crate::tools::skills::builtin::BUILTIN_FILES
            .iter()
            .find(|(rel, _)| *rel == "dock-harness/SKILL.md")
            .unwrap()
            .1;
        assert_eq!(std::fs::read_to_string(&stale).unwrap(), shipped);
        assert!(!leftover.exists() && !leftover.parent().unwrap().exists());
        assert!(!retired.exists() && !retired.parent().unwrap().exists());
        let skills = scan_all_at(&std::env::current_dir().unwrap());
        let names: Vec<_> = skills.iter().map(|s| s.name.as_str()).collect();
        // `workflow` 工具、`task` 的名册提示、`cordis_*` 工具的描述都指着 dock-harness：装了
        // dock 就得有这一份，不能只在仓库 `skills/` 里躺着。合并之前的五份不再出货。
        assert!(names.contains(&"dock-harness"), "{names:?}");
        for retired in [
            "dock-guide",
            "dock-config",
            "create-workflow",
            "create-agent-preset",
            "cordis-plugin-development",
        ] {
            assert!(
                !names.contains(&retired),
                "{retired} 并进了 dock-harness：{names:?}"
            );
        }
        let sc = skills.iter().find(|s| s.name == "dock-harness").unwrap();
        assert_eq!(sc.aliases, vec!["dock".to_string()], "/dock 是它的别名");
        assert_eq!(sc.scope, SkillScope::Builtin);
        // 同名用户技能覆盖内置。
        let user_dir = dock_base::config::dock_home()
            .join("skills")
            .join("dock-harness");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(
            user_dir.join("SKILL.md"),
            "---\nname: dock-harness\ndescription: user override\n---\nUser body.\n",
        )
        .unwrap();
        let skills = scan_all_at(&std::env::current_dir().unwrap());
        let sc = skills.iter().find(|s| s.name == "dock-harness").unwrap();
        assert_eq!(sc.scope, SkillScope::User);
        assert_eq!(sc.description, "user override");
    }
}
