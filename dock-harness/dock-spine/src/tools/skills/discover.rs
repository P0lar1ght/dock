//! Scan Dock skill directories and parse SKILL.md frontmatter.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

pub const MAX_NAME_LEN: usize = 64;
pub const MAX_DESCRIPTION_LEN: usize = 1024;
pub const MAX_WALK_DEPTH: usize = 5;
/// 一层最多看多少个目录：指到别处的链接、误放进来的整个仓库都不能把启动拖住。
const MAX_WALK_DIRS: usize = 2000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum SkillScope {
    /// 编译期嵌入、启动时物化到 `$DOCK_HOME/bundled/skills/`（最低优先级）
    Builtin,
    /// `~/.agents/skills/`：各家 agent 共用的。排在这么低，是为了多出这一层之后，
    /// 原来就在用的同名技能一个都不换。
    Shared,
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
            Self::Shared => "共享",
            Self::Bundled => "仓库",
            Self::User => "用户",
            Self::Agents => "agents",
            Self::Project => "项目",
        }
    }

    /// 跟项目无关：每个项目都看得到。
    pub fn is_global(self) -> bool {
        matches!(self, Self::Builtin | Self::Shared | Self::User)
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
            SkillScope::Shared => format!("~/.agents/skills/{}/SKILL.md", self.name),
            SkillScope::Bundled => format!("skills/{}/SKILL.md", self.name),
            SkillScope::User => format!("~/.dock/skills/{}/SKILL.md", self.name),
            SkillScope::Agents => format!(".agents/skills/{}/SKILL.md", self.name),
            SkillScope::Project => format!(".dock/skills/{}/SKILL.md", self.name),
        }
    }
}

/// 在 `cwd` 这个项目目录看得到的技能（内置 + 共享 + 用户级 + 这个目录的三层），不含用户
/// 关掉的：关掉的那份让位，低层的同名技能照常顶上。
pub fn scan_all_at(globals: &GlobalSkills, cwd: &Path) -> Vec<SkillInfo> {
    let disabled = Disabled::load();
    let mut map = IndexMap::new();
    for skill in every_layer(globals, cwd) {
        if !disabled.has(&skill.dir) {
            map.insert(skill.name.clone(), skill);
        }
    }
    map.into_values().collect()
}

/// 用户关掉的技能目录（`config.toml` 的 `[skills] disabled`）。
pub struct Disabled(std::collections::HashSet<PathBuf>);

impl Disabled {
    pub fn load() -> Self {
        Self(
            dock_base::config::load_disabled_skills()
                .iter()
                .map(|d| dir_key(d))
                .collect(),
        )
    }

    pub fn has(&self, dir: &Path) -> bool {
        // 绝大多数人一个都没关：不为这个去碰盘。
        !self.0.is_empty() && self.0.contains(&dir_key(dir))
    }
}

/// 一个技能目录的身份：上级目录解析到底，最后一段原样。`/tmp` 和 `/private/tmp` 算同一处；
/// 两个指到同一份文件的链接算两个技能（关一个不连累另一个）。
pub fn dir_key(dir: &Path) -> PathBuf {
    match (dir.parent().map(Path::canonicalize), dir.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => dir.to_path_buf(),
    }
}

/// 跟项目无关的那几层。一次看好几个项目时只扫一遍。
pub struct GlobalSkills(Vec<SkillInfo>);

impl GlobalSkills {
    pub fn scan() -> Self {
        let mut all = scan_dir(&materialize_bundled(), SkillScope::Builtin);
        all.extend(scan_dir(&shared_root(), SkillScope::Shared));
        all.extend(scan_dir(&user_root(), SkillScope::User));
        Self(all)
    }
}

fn shared_root() -> PathBuf {
    dock_base::config::agents_home().join("skills")
}

fn user_root() -> PathBuf {
    dock_base::config::dock_home().join("skills")
}

/// 项目自己的几层。项目就是主目录时，它的 `.agents/skills` 和共享那层是同一个目录
/// （`.dock/skills` 同理），不算两遍。
fn project_roots(cwd: &Path) -> Vec<(PathBuf, SkillScope)> {
    let globals = [shared_root(), user_root()].map(|r| r.canonicalize().unwrap_or(r));
    [
        (cwd.join("skills"), SkillScope::Bundled),
        (cwd.join(".agents").join("skills"), SkillScope::Agents),
        (cwd.join(".dock").join("skills"), SkillScope::Project),
    ]
    .into_iter()
    .filter(|(root, _)| {
        root.canonicalize()
            .map_or(true, |real| !globals.contains(&real))
    })
    .collect()
}

/// 各层的技能原样排好，低优先级在前（同名的后者覆盖前者）。内置最低：被任何更高层覆盖
/// （对齐 Grok bundled 语义）。
fn every_layer(globals: &GlobalSkills, cwd: &Path) -> Vec<SkillInfo> {
    let mut all = globals.0.clone();
    for (root, scope) in project_roots(cwd) {
        all.extend(scan_dir(&root, scope));
    }
    // 稳定排序：同一层里仍按发现的先后。
    all.sort_by_key(|s| s.scope);
    all
}

/// 扫描结果旧没旧，看这些文件和目录的修改时间：各层的根、放着技能的目录（装、删技能会动
/// 到它）、每份 SKILL.md、用户配置（开关在里面）。只 `stat`，每次开轮看一眼也不贵。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Stamp(Vec<(PathBuf, Option<std::time::SystemTime>)>);

impl Stamp {
    pub fn take(cwd: &Path, skills: &[SkillInfo]) -> Self {
        let mut paths = vec![
            dock_base::config::dock_home().join("config.toml"),
            shared_root(),
            user_root(),
        ];
        paths.extend(project_roots(cwd).into_iter().map(|(root, _)| root));
        for skill in skills {
            paths.extend(skill.dir.parent().map(Path::to_path_buf));
            paths.push(skill.path.clone());
        }
        paths.sort();
        paths.dedup();
        Self(
            paths
                .into_iter()
                .map(|p| {
                    let at = modified(&p);
                    (p, at)
                })
                .collect(),
        )
    }

    pub fn is_stale(&self) -> bool {
        self.0.iter().any(|(path, at)| modified(path) != *at)
    }
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// 设置页的一行：某一层的一份技能。
#[derive(Clone, Debug)]
pub struct LayeredSkill {
    pub skill: SkillInfo,
    /// 被更高层的同名技能盖住了，盖住它的那份在哪一层（只在开着的里面算：关掉的不盖别人，
    /// 自己也不算被盖）。
    pub shadowed_by: Option<SkillScope>,
    pub enabled: bool,
}

/// 设置页用：一个项目里每一层发现的技能都列出来（关掉的也列）。
pub fn scan_every_layer(cwd: &Path) -> Vec<LayeredSkill> {
    scan_projects(&[cwd.to_path_buf()]).remove(0)
}

/// 同 [`scan_every_layer`]，一次看好几个项目，和 `projects` 一一对应。
pub fn scan_projects(projects: &[PathBuf]) -> Vec<Vec<LayeredSkill>> {
    let globals = GlobalSkills::scan();
    let disabled = Disabled::load();
    projects
        .iter()
        .map(|cwd| layered(every_layer(&globals, cwd), &disabled))
        .collect()
}

fn layered(skills: Vec<SkillInfo>, disabled: &Disabled) -> Vec<LayeredSkill> {
    let mut out: Vec<LayeredSkill> = skills
        .into_iter()
        .map(|skill| LayeredSkill {
            enabled: !disabled.has(&skill.dir),
            shadowed_by: None,
            skill,
        })
        .collect();
    // 低到高排的：同名里最后一个开着的赢。
    let mut winner: std::collections::HashMap<String, (usize, SkillScope)> = Default::default();
    for (i, row) in out.iter().enumerate().filter(|(_, r)| r.enabled) {
        winner.insert(row.skill.name.clone(), (i, row.skill.scope));
    }
    for (i, row) in out.iter_mut().enumerate().filter(|(_, r)| r.enabled) {
        row.shadowed_by = winner
            .get(&row.skill.name)
            .filter(|(at, _)| *at != i)
            .map(|(_, scope)| *scope);
    }
    out
}

/// 能不能卸载这个技能：能就回要扔掉的目录，不能就说清为什么。
///
/// 扔的是整个目录，所以目录里不许有别的技能，也不许就是扫描根本身（SKILL.md 直接摆在
/// `skills/` 里的那种：扔掉会连同目录里无关的东西一起没了）。
pub fn uninstall_dir(rows: &[LayeredSkill], path: &Path) -> Result<PathBuf, String> {
    let skill = &rows
        .iter()
        .find(|r| r.skill.path == path)
        .ok_or("没有这个技能，刷新一下再试")?
        .skill;
    if skill.scope == SkillScope::Builtin {
        return Err("Dock 自带的技能不能卸载，不想用就关掉".into());
    }
    if skill.dir.file_name().is_some_and(|n| n == "skills") {
        return Err(format!(
            "SKILL.md 直接放在 {} 里，卸载会带走整个目录，请自己处理",
            skill.dir.display()
        ));
    }
    let nested: Vec<&str> = rows
        .iter()
        .filter(|r| r.skill.path != skill.path && r.skill.dir.starts_with(&skill.dir))
        .map(|r| r.skill.name.as_str())
        .collect();
    if !nested.is_empty() {
        return Err(format!(
            "这个目录里还有别的技能（{}），先处理它们",
            nested.join("、")
        ));
    }
    Ok(skill.dir.clone())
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
    walk_for_skill_md(dir, &mut paths, 0, &mut 0);
    paths
}

fn walk_for_skill_md(dir: &Path, paths: &mut Vec<PathBuf>, depth: usize, walked: &mut usize) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_name() != ".git" && e.file_name() != "node_modules")
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    // 先把这一层的都认完再往下走：数量到顶时，丢的是深处的，不是排在后面的技能。
    for path in &dirs {
        let skill_md = path.join("SKILL.md");
        if skill_md.is_file() {
            paths.push(skill_md);
        }
    }
    for path in &dirs {
        *walked += 1;
        if *walked > MAX_WALK_DIRS {
            return;
        }
        walk_for_skill_md(path, paths, depth + 1, walked);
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
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(yaml)
        .or_else(|_| serde_yaml::from_str(&quote_plain_values(yaml)))
    else {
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

/// 给别家写的 frontmatter 兜底：`description: Use when: the user asks` 严格说不是合法 YAML
/// （值里又有一个冒号），很多解析器照收。把顶层没加引号的值加上引号再试一次。
fn quote_plain_values(yaml: &str) -> String {
    yaml.lines()
        .map(|line| match line.split_once(": ") {
            Some((key, value))
                if !line.starts_with([' ', '\t', '#', '-'])
                    && !value.trim().is_empty()
                    && !value
                        .trim_start()
                        .starts_with(['"', '\'', '[', '{', '|', '>', '&', '*', '!', '#']) =>
            {
                let value = value.trim().replace('\\', "\\\\").replace('"', "\\\"");
                format!("{key}: \"{value}\"")
            }
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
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

    /// 值里带冒号的说明是别家技能里最常见的坏 YAML：照样读得出来，开关类的键也不受影响。
    #[test]
    fn a_description_with_a_colon_still_parses() {
        let raw = "---\nname: pdf\ndescription: Use when: the user says \"PDF\" or C:\\x\nuser-invocable: false\npaths: [\"*.pdf\"]\n---\nbody\n";
        assert!(serde_yaml::from_str::<serde_yaml::Value>(frontmatter_yaml(raw).unwrap()).is_err());
        let fm = parse_frontmatter(raw);
        assert_eq!(fm.name.as_deref(), Some("pdf"));
        assert_eq!(
            fm.description.as_deref(),
            Some("Use when: the user says \"PDF\" or C:\\x")
        );
        assert!(!fm.user_invocable);
        assert_eq!(fm.paths, Some(vec!["*.pdf".to_string()]));
    }

    /// 共享目录（`~/.agents/skills`）：读得到，但同名时让着项目和 `~/.dock/skills`；项目就是
    /// 主目录时同一个目录不算两遍。
    #[test]
    fn shared_skills_are_found_and_yield_to_everything_but_the_builtin_ones() {
        let _env = dock_base::test_env::scoped().home();
        let project = tempfile::tempdir().unwrap();
        let put = |root: &Path, name: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let at = root.display();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: from {at}\n---\nbody\n"),
            )
            .unwrap();
        };
        for name in ["only-shared", "in-repo", "in-user", "dock-harness"] {
            put(&shared_root(), name);
        }
        put(&project.path().join("skills"), "in-repo");
        put(&user_root(), "in-user");
        // 别的工具留下的依赖目录里有 SKILL.md 也不算。
        put(&shared_root().join("node_modules"), "vendored");

        let found = scan_all_at(&GlobalSkills::scan(), project.path());
        let scope = |name: &str| found.iter().find(|s| s.name == name).map(|s| s.scope);
        assert_eq!(scope("only-shared"), Some(SkillScope::Shared));
        assert_eq!(scope("in-repo"), Some(SkillScope::Bundled));
        assert_eq!(scope("in-user"), Some(SkillScope::User));
        assert_eq!(scope("dock-harness"), Some(SkillScope::Shared));
        assert_eq!(scope("vendored"), None);

        let rows = scan_every_layer(project.path());
        let by = |name: &str| {
            rows.iter()
                .find(|r| r.skill.name == name && r.skill.scope == SkillScope::Shared)
                .unwrap()
                .shadowed_by
        };
        assert_eq!(by("in-repo"), Some(SkillScope::Bundled));
        assert_eq!(by("in-user"), Some(SkillScope::User));
        assert_eq!(by("only-shared"), None);

        let home = dock_base::config::agents_home();
        let rows = scan_every_layer(home.parent().unwrap());
        assert_eq!(
            rows.iter()
                .filter(|r| r.skill.name == "only-shared")
                .count(),
            1
        );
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
        let skills = scan_all_at(&GlobalSkills::scan(), &std::env::current_dir().unwrap());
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
        let skills = scan_all_at(&GlobalSkills::scan(), &std::env::current_dir().unwrap());
        let sc = skills.iter().find(|s| s.name == "dock-harness").unwrap();
        assert_eq!(sc.scope, SkillScope::User);
        assert_eq!(sc.description, "user override");
    }
}
