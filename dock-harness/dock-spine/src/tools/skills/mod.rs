//! Named `"skills"` catalog + `skill` model tool. Fail-open.

pub(crate) mod builtin;
mod discover;
mod listing;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Inject, Plugin};

use crate::agent::presets::AgentPresets;
use crate::host::settings::AppSettings;
use crate::host::slash::{ExtraSlashKind, Slash, SlashEntry};
use crate::names::{
    AGENT_PRESETS, PRE_STEP, SESSIONS, SETTINGS, SKILLS, SLASH, TOOLS, TOOLS_EXECUTE,
};
use crate::prompt::listing::wants_listing;
use crate::session::log::Sessions;
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use dock_base::types::{LogEvent, PreStep, ToolCall, ToolResult, ToolSpec};

use discover::GlobalSkills;
pub use discover::{
    apply_substitutions, extract_skill_body, scan_every_layer, scan_projects, LayeredSkill,
    SkillInfo, SkillScope,
};
pub use listing::{listable, listing_budget_chars, overlay_body, render_listing};

const SKILL_TOOL_DESC: &str = "Load a skill's SKILL.md body into this turn. Prefer `/name` (user slash) when the user invoked it; use this tool when a listed skill matches the task. `name` is the skill id from the catalog. Optional `args` fill $ARGUMENTS.";
const SKILL_TOOL_PARAMS: &str = r#"{"type":"object","properties":{"name":{"type":"string","description":"Skill id (slash name)."},"args":{"type":"string","description":"Optional arguments substituted for $ARGUMENTS."}},"required":["name"]}"#;

/// 一个项目目录看得到的技能：内置 + 共享（`~/.agents/skills`）+ 用户级 + 这个目录的
/// `skills/` `.agents/skills/` `.dock/skills/`。桌面 GUI 每个会话一个项目，所以按目录各存一份。
struct Catalog {
    skills: Vec<SkillInfo>,
    /// First rendered listing, per preset skill filter (`skills` in the preset
    /// YAML; `None` = every skill). A catalog reminder that re-rendered on
    /// every window / activation change would append a new copy per step, so
    /// the text stays stable; mid-session additions go out as a separate
    /// delta (see [`Skills::added_since_listing`]).
    frozen_listing: std::collections::HashMap<Option<Vec<String>>, String>,
    /// 冻结那一刻那份目录覆盖的技能名（含超出预算没列出来的）：之后才可用的就是「新增」。
    frozen_names: std::collections::HashMap<Option<Vec<String>>, HashSet<String>>,
    /// 扫的时候盘上的样子：装了、删了、改了技能就对不上，见 [`Skills::refresh`]。
    stamp: discover::Stamp,
}

impl Catalog {
    fn scan(globals: &GlobalSkills, cwd: &std::path::Path) -> Self {
        let skills = discover::scan_all_at(globals, cwd);
        Self {
            stamp: discover::Stamp::take(cwd, &skills),
            skills,
            frozen_listing: std::collections::HashMap::new(),
            frozen_names: std::collections::HashMap::new(),
        }
    }

    /// 重扫。中途在别处发现的（不在那几层里，扫不出来）还在就留着。
    ///
    /// 冻结的目录：列过的一个没少也没变（只是多装了新的）就不动，新的走「新增技能」那条
    /// 增量；不然作废，正在聊的会话下一步收到新的一份。
    fn rescan(&mut self, globals: &GlobalSkills, cwd: &std::path::Path) {
        let disabled = discover::Disabled::load();
        let mut fresh = Self::scan(globals, cwd);
        for old in &self.skills {
            if old.path.is_file()
                && !disabled.has(&old.dir)
                && !fresh.skills.iter().any(|s| s.name == old.name)
            {
                fresh.skills.push(old.clone());
            }
        }
        let find =
            |skills: &[SkillInfo], name: &str| skills.iter().find(|s| s.name == name).cloned();
        for (filter, names) in self.frozen_names.drain() {
            let intact = names.iter().all(|name| {
                let before = find(&self.skills, name);
                before.is_some() && before == find(&fresh.skills, name)
            });
            if let Some(text) = self.frozen_listing.remove(&filter).filter(|_| intact) {
                fresh.frozen_listing.insert(filter.clone(), text);
                fresh.frozen_names.insert(filter, names);
            }
        }
        *self = fresh;
    }
}

struct SkillsInner {
    /// 项目目录 → 那里看得到的技能。启动目录那份在挂载时扫，其余第一次用到时扫。
    catalogs: std::collections::HashMap<PathBuf, Catalog>,
    activated: HashSet<String>,
    extras: Vec<Disposable>,
    overlay: Option<Disposable>,
}

/// Named `"skills"` service. Live-look at the call site.
#[derive(Clone)]
pub struct Skills {
    ctx: Context,
    inner: Arc<Mutex<SkillsInner>>,
}

impl Skills {
    fn discover(ctx: Context) -> Self {
        let cwd = crate::session::cwd::current_cwd();
        let catalog = Catalog::scan(&GlobalSkills::scan(), &cwd);
        let skills = Self {
            ctx,
            inner: Arc::new(Mutex::new(SkillsInner {
                catalogs: std::collections::HashMap::from([(cwd, catalog)]),
                activated: HashSet::new(),
                extras: Vec::new(),
                overlay: None,
            })),
        };
        skills.sync_slash();
        skills
    }

    /// 正在跑的会话的项目目录（不在任何一轮里就是进程 cwd）。
    fn cwd() -> PathBuf {
        crate::session::cwd::current_cwd()
    }

    /// 在 `cwd` 那份目录上做事；第一次用到这个目录就扫一遍（扫出新技能要补斜杠）。
    fn with_catalog<R>(
        &self,
        cwd: &std::path::Path,
        f: impl FnOnce(&mut Catalog, &HashSet<String>) -> R,
    ) -> R {
        let (out, fresh) = {
            let mut inner = self.inner.lock().unwrap();
            let fresh = !inner.catalogs.contains_key(cwd);
            if fresh {
                inner
                    .catalogs
                    .insert(cwd.to_path_buf(), Catalog::scan(&GlobalSkills::scan(), cwd));
            }
            let SkillsInner {
                catalogs,
                activated,
                ..
            } = &mut *inner;
            let catalog = catalogs.get_mut(cwd).expect("just inserted");
            (f(catalog, activated), fresh)
        };
        if fresh {
            self.sync_slash();
        }
        out
    }

    /// 写 reminder 的会话：正在跑的那一页；不在任何一轮里才落回挂载时的那页。
    fn target_sessions(&self) -> Option<Arc<Sessions>> {
        crate::tools::registry::exec_ctx()
            .and_then(|ctx| ctx.get::<Sessions>(SESSIONS))
            .or_else(|| self.ctx.get::<Sessions>(SESSIONS))
    }

    /// 正在跑的那一页的预设（技能名单在它身上）；不在任何一轮里落回挂载时的那页。
    fn target_presets(&self) -> Option<Arc<AgentPresets>> {
        crate::tools::registry::exec_ctx()
            .and_then(|ctx| ctx.get::<AgentPresets>(AGENT_PRESETS))
            .or_else(|| self.ctx.get::<AgentPresets>(AGENT_PRESETS))
    }

    /// 正在跑的那一页的预设准用这个技能吗（`skills` 名单）。
    pub fn allowed_here(&self, name: &str) -> bool {
        self.target_presets().is_none_or(|p| p.allows_skill(name))
    }

    /// 正在跑的会话的项目看得到的技能。
    pub fn catalog(&self) -> Vec<SkillInfo> {
        self.catalog_at(&Self::cwd())
    }

    /// 某个项目目录看得到的技能。
    pub fn catalog_at(&self, cwd: &std::path::Path) -> Vec<SkillInfo> {
        self.with_catalog(cwd, |c, _| c.skills.clone())
    }

    pub fn listing_text(&self) -> String {
        self.listing_text_at(&Self::cwd())
    }

    /// `cwd` 那个项目的技能 listing（第一次渲染后冻结），按正在跑的那一页的预设过滤。
    pub fn listing_text_at(&self, cwd: &std::path::Path) -> String {
        let filter = self.target_presets().and_then(|p| p.skill_filter());
        self.listing_text_filtered(cwd, filter)
    }

    /// `cwd` 那个项目、只留预设名单（`filter`）里的技能的 listing。每份名单各冻结一份。
    pub fn listing_text_filtered(
        &self,
        cwd: &std::path::Path,
        filter: Option<Vec<String>>,
    ) -> String {
        if let Some(frozen) = self.with_catalog(cwd, |c, _| c.frozen_listing.get(&filter).cloned())
        {
            return frozen;
        }
        let window = self
            .target_sessions()
            .map(|s| s.usage().window)
            .filter(|w| *w > 0)
            .or_else(|| {
                self.ctx.get::<AppSettings>(SETTINGS).and_then(|s| {
                    s.catalog()
                        .into_iter()
                        .find(|m| m.id == s.model())
                        .and_then(|m| m.context_window)
                })
            })
            .unwrap_or(128_000);
        self.with_catalog(cwd, |c, activated| {
            if let Some(frozen) = c.frozen_listing.get(&filter) {
                return frozen.clone();
            }
            let mut list: Vec<&SkillInfo> = listable(&c.skills, activated)
                .into_iter()
                .filter(|s| skill_in(filter.as_deref(), &s.name))
                .collect();
            // 离项目越近的越靠前：放不下时从后面丢，丢的先是哪都能用的那些。
            list.sort_by_key(|s| std::cmp::Reverse(s.scope));
            let text = render_listing(&list, listing_budget_chars(window));
            c.frozen_names.insert(
                filter.clone(),
                list.iter().map(|s| s.name.clone()).collect(),
            );
            c.frozen_listing.insert(filter.clone(), text.clone());
            text
        })
    }

    /// `cwd` 那个项目、预设名单 `filter` 下，那份冻结的目录之后才可用的技能（中途在磁盘上
    /// 发现的、按 `paths` 激活的），按目录顺序。目录还没冻结就是空的——冻结时会把它们列进去。
    ///
    /// 目录文案不随这些变化重写（重写一次就多一份副本），模型靠自带插件 `listings` 发的
    /// 增量知道它们；告诉过没有，插件从历史里看。
    pub fn added_since_listing(
        &self,
        cwd: &std::path::Path,
        filter: Option<&[String]>,
    ) -> Vec<SkillInfo> {
        let key = filter.map(<[String]>::to_vec);
        self.with_catalog(cwd, |c, activated| {
            let Some(frozen) = c.frozen_names.get(&key) else {
                return Vec::new();
            };
            listable(&c.skills, activated)
                .into_iter()
                .filter(|s| skill_in(filter, &s.name) && !frozen.contains(&s.name))
                .cloned()
                .collect()
        })
    }

    /// Rows behind the `/context` 技能 slice.
    ///
    /// Derived from the *frozen* listing when one exists: the catalog reminder
    /// is not re-rendered as activations change, so re-running `listable`
    /// against the live set would report skills the model was never told about.
    pub fn occupancy_rows(&self) -> Vec<(String, u64, String)> {
        let filter = self.target_presets().and_then(|p| p.skill_filter());
        let (catalog, frozen, activated) = self.with_catalog(&Self::cwd(), |c, activated| {
            (
                c.skills.clone(),
                c.frozen_listing.get(&filter).cloned(),
                activated.clone(),
            )
        });
        let listed = frozen.as_ref().map(|frozen| listed_names(frozen));
        let list = listable(&catalog, &activated);
        list.into_iter()
            .filter(|s| skill_in(filter.as_deref(), &s.name))
            .filter(|s| listed.as_ref().is_none_or(|names| names.contains(&s.name)))
            .map(|s| {
                let mut text = s.name.clone();
                text.push('\n');
                text.push_str(&s.description);
                (
                    s.name.clone(),
                    occupancy_estimate(&text),
                    s.description.clone(),
                )
            })
            .collect()
    }

    /// 按名字找；名字没对上再按别名（`aliases`）找，所以 `/dock` 和 `/dock-harness`
    /// 落到同一个技能。真名优先：别名撞上别的技能的真名时，那个技能赢。
    pub fn get(&self, name: &str) -> Option<SkillInfo> {
        self.with_catalog(&Self::cwd(), |c, _| {
            c.skills
                .iter()
                .find(|s| s.name == name)
                .or_else(|| {
                    c.skills
                        .iter()
                        .find(|s| s.aliases.iter().any(|a| a == name))
                })
                .cloned()
        })
    }

    /// paths 渐进披露：匹配文件被触碰过才激活（对齐 Grok，激活前不进 listing
    /// 也不可被 `skill` 工具加载；`/name` 用户斜杠不受限）。
    pub fn is_activated(&self, name: &str) -> bool {
        self.inner.lock().unwrap().activated.contains(name)
    }

    pub fn load(&self, name: &str, args: &str) -> Result<(SkillInfo, String), String> {
        let skill = self
            .get(name)
            .ok_or_else(|| format!("unknown skill {name:?}"))?;
        let raw = std::fs::read_to_string(&skill.path)
            .map_err(|e| format!("read {}: {e}", skill.path.display()))?;
        let body = apply_substitutions(&extract_skill_body(&raw), args, &skill.dir);
        Ok((skill, body))
    }

    /// 设置页的开关：`path` 是那份 SKILL.md，`projects` 是界面列得出的项目目录。记在用户配置
    /// 的 `[skills] disabled`，立刻生效：斜杠、技能目录、`skill` 工具都跟着变。
    pub fn set_enabled(
        &self,
        projects: &[PathBuf],
        path: &std::path::Path,
        enabled: bool,
    ) -> Result<(), String> {
        let (rows, at) = find_row(projects, path)?;
        remember_disabled(&rows[at].skill.dir, !enabled)?;
        self.reload();
        Ok(())
    }

    /// 卸载：整个技能目录移到系统废纸篓（没有废纸篓就报错，不硬删）。自带的不能卸载。
    pub fn uninstall(&self, projects: &[PathBuf], path: &std::path::Path) -> Result<(), String> {
        let (rows, _) = find_row(projects, path)?;
        let dir = discover::uninstall_dir(&rows, path)?;
        let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
            return Err(format!("{} 不是技能目录", dir.display()));
        };
        dock_base::workspace_files::move_to_trash(parent, &name.to_string_lossy())
            .map_err(|e| e.to_string())?;
        // 关掉的记录一起去掉：以后装回同一个位置的，不该一装上就是关着的。
        let forgot = remember_disabled(&dir, false);
        self.reload();
        forgot
    }

    /// 盘上或开关变了：扫过的项目全部重扫，斜杠表跟着换。
    pub fn reload(&self) {
        self.rescan(|_, _| true);
    }

    /// `cwd` 那个项目的技能在盘上变过（别的工具刚装了一个、用户手改了配置）就重扫，没变
    /// 只花几十次 `stat`。每次开轮、列命令之前叫一次，所以装完新技能不用重启。
    pub fn refresh(&self, cwd: &std::path::Path) {
        self.rescan(|at, catalog| at == cwd && catalog.stamp.is_stale());
    }

    /// 同 [`Self::refresh`]，看所有扫过的项目（打开设置页时）。
    pub fn refresh_all(&self) {
        self.rescan(|_, catalog| catalog.stamp.is_stale());
    }

    fn rescan(&self, wanted: impl Fn(&std::path::Path, &Catalog) -> bool) {
        {
            let mut inner = self.inner.lock().unwrap();
            let mut due = inner
                .catalogs
                .iter_mut()
                .filter(|(cwd, catalog)| wanted(cwd, catalog))
                .peekable();
            if due.peek().is_none() {
                return;
            }
            let globals = GlobalSkills::scan();
            for (cwd, catalog) in due {
                catalog.rescan(&globals, cwd);
            }
        }
        self.sync_slash();
    }

    fn inject_slash(&self, user: &str) {
        let Some((name, args)) = parse_slash_invoke(user) else {
            return;
        };
        let builtin = self
            .ctx
            .get::<Slash>(SLASH)
            .is_some_and(|slash| slash.is_builtin(name));
        if name == "skills" || builtin {
            return;
        }
        let Some(skill) = self.get(name) else {
            return;
        };
        if !skill.user_invocable {
            return;
        }
        let Ok((skill, body)) = self.load(name, args) else {
            return;
        };
        let Some(sessions) = self.target_sessions() else {
            return;
        };
        sessions.append(LogEvent::SystemReminder(format_skill_block(
            &skill, args, &body,
        )));
    }

    fn notice_paths(&self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let mut discovered = Vec::new();
        for path in paths {
            if let Some(skill_md) = skill_md_near(path) {
                if let Some(skill) =
                    discover::parse_skill_file(&skill_md, discover::SkillScope::Project)
                {
                    discovered.push(skill);
                }
            }
            if path.is_dir() {
                for skill in discover::scan_dir(path, discover::SkillScope::Project) {
                    discovered.push(skill);
                }
            }
        }
        if discovered.is_empty() && !paths.iter().any(|p| discover::path_near_skills(p)) {
            self.activate_for_paths(paths);
            return;
        }
        // agent 碰一下关掉的技能目录，不能又把它带回来。
        let disabled = discover::Disabled::load();
        discovered.retain(|s| !disabled.has(&s.dir));
        let cwd = Self::cwd();
        let fresh: Vec<SkillInfo> = self.with_catalog(&cwd, |c, _| {
            let mut fresh = Vec::new();
            for skill in discovered {
                if c.skills.iter().any(|s| s.path == skill.path) {
                    continue;
                }
                c.skills.retain(|s| s.name != skill.name);
                c.skills.push(skill.clone());
                fresh.push(skill);
            }
            fresh
        });
        self.activate_for_paths(paths);
        // 模型那边不在这里说：自带插件 `listings` 下一步开头从 `host.view("skills")` 的
        // `added` 里看到它们，只补还没告诉过的。
        if !fresh.is_empty() {
            self.sync_slash();
        }
    }

    fn activate_for_paths(&self, paths: &[PathBuf]) {
        let gated = self.catalog();
        {
            let mut inner = self.inner.lock().unwrap();
            let names: Vec<String> = gated
                .iter()
                .filter(|skill| {
                    skill
                        .paths
                        .as_ref()
                        .is_some_and(|patterns| discover::paths_gate_match(patterns, paths))
                })
                .map(|skill| skill.name.clone())
                .collect();
            // 激活了就进 `added`：自带插件 `listings` 下一步告诉模型。
            inner.activated.extend(names);
        }
    }

    fn sync_slash(&self) {
        let Some(slash) = self.ctx.get::<Slash>(SLASH) else {
            return;
        };
        // 整次同步在一把锁里：两页同时重扫时，后到的不会拿旧目录盖掉新的，也不会丢掉
        // 对方登记的句柄。`Slash::register` / 注销只动斜杠表自己的锁，不回头碰这里。
        let mut inner = self.inner.lock().unwrap();
        // 斜杠表是全局的：列出所有已扫过的项目里的技能（同名只留一条）。用不了的
        // 那个项目里按 `/name` 也只是当普通文字发出去。
        let catalog: Vec<SkillInfo> = {
            let mut seen = HashSet::new();
            inner
                .catalogs
                .values()
                .flat_map(|c| c.skills.iter())
                .filter(|s| seen.insert(s.name.clone()))
                .cloned()
                .collect()
        };
        let overlay_text = overlay_body(&catalog);
        // 先注销上一轮登记的：`Disposable` 丢掉不会注销，只清句柄的话旧条目一直留着，
        // 同名再登记撞上 duplicate 被跳过——`/skills` 的列表、描述都停在第一次同步。
        let overlay_old = inner.overlay.take();
        for old in inner.extras.drain(..).chain(overlay_old) {
            old.dispose_sync();
        }
        let overlay = slash
            .register(SlashEntry {
                command: "skills".into(),
                description: "列出已发现的技能".into(),
                kind: ExtraSlashKind::Overlay,
                text: overlay_text,
                title: "技能".into(),
                send: false,
            })
            .ok();
        let mut extras = Vec::new();
        for skill in &catalog {
            if !skill.user_invocable || skill.name == "skills" {
                continue;
            }
            if slash.is_builtin(&skill.name) {
                continue;
            }
            let entry = SlashEntry {
                command: skill.name.clone(),
                description: skill.description.clone(),
                kind: ExtraSlashKind::Prompt,
                text: format!("/{}", skill.name),
                title: String::new(),
                send: true,
            };
            if let Ok(d) = slash.register(entry) {
                extras.push(d);
            }
            // 别名各登记一条斜杠；撞上内置命令或别的技能的真名就让给它们。
            for alias in &skill.aliases {
                if slash.is_builtin(alias) || catalog.iter().any(|s| &s.name == alias) {
                    continue;
                }
                let entry = SlashEntry {
                    command: alias.clone(),
                    description: format!("= /{}：{}", skill.name, skill.description),
                    kind: ExtraSlashKind::Prompt,
                    text: format!("/{alias}"),
                    title: String::new(),
                    send: true,
                };
                if let Ok(d) = slash.register(entry) {
                    extras.push(d);
                }
            }
        }
        inner.overlay = overlay;
        inner.extras = extras;
    }
}

/// 界面列得出的那份技能，连同它所在项目的全部技能（判断目录里有没有套着别的）。
fn find_row(
    projects: &[PathBuf],
    path: &std::path::Path,
) -> Result<(Vec<LayeredSkill>, usize), String> {
    scan_projects(projects)
        .into_iter()
        .find_map(|rows| {
            let at = rows.iter().position(|r| r.skill.path == path)?;
            Some((rows, at))
        })
        .ok_or_else(|| "没有这个技能，刷新一下再试".to_string())
}

/// 把一个技能目录记进 / 移出 `[skills] disabled`。
fn remember_disabled(dir: &std::path::Path, disabled: bool) -> Result<(), String> {
    // 读改写在一把锁里：连着拨两个开关，后一个不能拿旧名单盖掉前一个。
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let key = discover::dir_key(dir);
    let before = dock_base::config::load_disabled_skills();
    let mut dirs = before.clone();
    dirs.retain(|d| discover::dir_key(d) != key);
    if disabled {
        dirs.push(key);
    }
    if dirs == before {
        return Ok(());
    }
    dock_base::config::edit::write_disabled_skills(&dirs)
}

/// 这个名字的技能盘上有，但都被用户关掉了。
fn turned_off(cwd: &std::path::Path, name: &str) -> bool {
    let rows = scan_every_layer(cwd);
    let mut named = rows
        .iter()
        .filter(|r| r.skill.name == name || r.skill.aliases.iter().any(|a| a == name))
        .peekable();
    named.peek().is_some() && named.all(|r| !r.enabled)
}

/// Entry names actually present in a rendered listing (`- \`name\` …`).
fn listed_names(listing: &str) -> HashSet<String> {
    listing
        .lines()
        .filter_map(|line| line.strip_prefix("- `"))
        .filter_map(|rest| rest.split('`').next())
        .map(str::to_string)
        .collect()
}

fn occupancy_estimate(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut other = 0u64;
    for c in text.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    other + ascii.saturating_add(3) / 4
}

fn format_skill_block(skill: &SkillInfo, args: &str, body: &str) -> String {
    if args.is_empty() {
        format!(
            "<skill name=\"{}\" path=\"{}\">\n{body}\n</skill>",
            skill.name,
            skill.display_path()
        )
    } else {
        format!(
            "<skill name=\"{}\" args=\"{}\" path=\"{}\">\n{body}\n</skill>",
            skill.name,
            args,
            skill.display_path()
        )
    }
}

fn parse_slash_invoke(user: &str) -> Option<(&str, &str)> {
    let t = user.trim();
    let rest = t.strip_prefix('/')?;
    let (name, args) = match rest.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim()),
        None => (rest, ""),
    };
    if name.is_empty() {
        return None;
    }
    Some((name, args))
}

fn skill_md_near(path: &std::path::Path) -> Option<PathBuf> {
    if path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") && path.is_file() {
        return Some(path.to_path_buf());
    }
    let mut dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    for _ in 0..6 {
        let candidate = dir.join("SKILL.md");
        if candidate.is_file() {
            return Some(candidate);
        }
        if !discover::path_near_skills(&dir) {
            break;
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
    None
}

/// 附属文件最多列几个。分层技能（`references/` + `examples/`）一般十来个。
const MAX_SIBLINGS: usize = 20;

/// 技能目录下除 `SKILL.md` 外的文件，相对路径（`references/api.md`），往下两层。
/// 只列目录名的话模型拿不到能读的路径，分层就白做了。
fn sibling_files(dir: &std::path::Path) -> Vec<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, depth: usize, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                if depth < 2 {
                    walk(root, &path, depth + 1, out);
                }
            } else if !(depth == 0 && name == "SKILL.md") {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut names = Vec::new();
    walk(dir, dir, 0, &mut names);
    names.sort();
    names.truncate(MAX_SIBLINGS);
    names
}

/// 历史里那份技能目录的开头。结构化标记：会话里要认出「哪一条 reminder 是目录副本」
/// 才谈得上判断该不该重注（压缩抹掉旧副本、`/resume` 回放旧版）。
const LISTING_MARKER: &str = "<system-reminder>\n可用技能";
/// 切换预设后旧目录还在历史里，补一句让它失效，免得模型照着调一颗已经不存在的工具。
const RETRACT_MARKER: &str = "<system-reminder>\n技能目录不再适用";
/// 目录发出之后才可用的技能（自带插件 `listings` 发的增量）的开头。不能以上面两个标记开头：
/// 那样会被当成目录副本，目录就每一步都重发。
const ADDED_MARKER: &str = "<system-reminder>\n新增技能";

/// 本会话实际注入的那份目录（`/context` 用它报「已计入消息」）。最近一条是撤回说明
/// 时算没有。
pub(crate) fn injected_copy(exec: &Context) -> Option<String> {
    crate::prompt::items::latest_with_markers(
        &exec.get::<Sessions>(SESSIONS)?.model_history(),
        &[LISTING_MARKER, RETRACT_MARKER],
    )
    .filter(|t| t.starts_with(LISTING_MARKER))
}

/// `host.view("skills")`（docs/HARNESS-POLICY.md 第 4 节）：`allowed` = 这一页叫得动
/// `skill`（主会话，或 `listings: true` 的子代理）；`body` = 目录（含包裹，首帧冻结；
/// `null` = 目录为空或没挂目录服务）；`retract` = 叫不动时撤回旧目录的那句；`markers` =
/// 认副本用的两个开头（目录 / 撤回）。
///
/// 目录冻结之后才可用的（中途发现的、按 `paths` 激活的）在 `added`：每条 `name`、`row`
/// （同目录的写法）、`brief`（只剩名字）；`added_head` 是增量的开头（以 `added_marker` 开头），
/// `budget` 是一条增量能占的字数。放哪、怎么重发、告诉过没有是自带插件 `listings` 的策略。
pub(crate) fn view(exec: &Context) -> Option<serde_json::Value> {
    let allowed = wants_listing(exec, "skill");
    // 只列这一页的预设开了的技能（预设 YAML 的 `skills`）。
    let filter = exec
        .get::<AgentPresets>(AGENT_PRESETS)
        .and_then(|p| p.skill_filter());
    let cwd = crate::session::cwd::session_cwd(exec);
    // 叫不动就不算：目录首帧冻结，不能在不发它的时候先冻上。
    let skills = allowed.then(|| exec.get::<Skills>(SKILLS)).flatten();
    let body = skills
        .as_ref()
        .map(|s| s.listing_text_filtered(&cwd, filter.clone()))
        .filter(|listing| !listing.trim().is_empty())
        .map(|listing| format!("<system-reminder>\n{listing}</system-reminder>"));
    // 先拿目录（第一次会冻结），再算冻结之后多出来的。
    let added: Vec<serde_json::Value> = skills
        .map(|s| s.added_since_listing(&cwd, filter.as_deref()))
        .unwrap_or_default()
        .iter()
        .map(|skill| {
            let (row, brief) = crate::prompt::listing::entry_rows(skill);
            serde_json::json!({ "name": skill.name, "row": row, "brief": brief })
        })
        .collect();
    Some(serde_json::json!({
        "allowed": allowed,
        "body": body,
        "retract": format!(
            "{RETRACT_MARKER}：当前预设调不动 `skill`，上面那份清单照着调会被拒绝。\n</system-reminder>"
        ),
        "markers": [LISTING_MARKER, RETRACT_MARKER],
        "added": added,
        "added_marker": ADDED_MARKER,
        "added_head": format!(
            "{ADDED_MARKER}（目录发出之后才可用；用 `/name` 或 `skill` 工具加载全文）：\n\n"
        ),
        "budget": crate::prompt::listing::budget_on(exec),
    }))
}

pub fn skills() -> Plugin {
    plugin("skills", Inject::from([SLASH]), |ctx, _: &()| {
        let handle = Skills::discover(ctx.clone());
        let ctx_pre = ctx.clone();
        let _ = ctx.on_waterfall(PRE_STEP, move |step: PreStep, args| {
            let next = args.next::<PreStep>().unwrap_or(step);
            // Main session only: `/name args` comes from the prompt bar, and
            // the SKILL.md body can only be appended to the main session.
            if next.enter && next.is_main_session() {
                if let Some(skills) = ctx_pre.get::<Skills>(SKILLS) {
                    skills.refresh(&Skills::cwd());
                    skills.inject_slash(&next.user);
                }
            }
            next
        });
        let ctx_exec = ctx.clone();
        let _ = ctx.on_waterfall(TOOLS_EXECUTE, move |result: ToolResult, args| {
            let result = args.next::<ToolResult>().unwrap_or(result);
            if let Some(skills) = ctx_exec.get::<Skills>(SKILLS) {
                let call_args = arguments_for(&ctx_exec, &result);
                let paths =
                    discover::extract_paths_from_tool(&result.name, &call_args, &result.content);
                if !paths.is_empty() {
                    skills.notice_paths(&paths);
                }
            }
            result
        });
        Ok(Some(ctx.provide(SKILLS, handle)?))
    })
}

/// 技能 `name` 在预设名单（`None` = 全部）里吗。写法同常驻工具：全名或 `前缀*`。
fn skill_in(filter: Option<&[String]>, name: &str) -> bool {
    filter.is_none_or(|l| crate::agent::presets::resident_matches(l, name))
}

fn arguments_for(ctx: &Context, result: &ToolResult) -> String {
    let Some(sessions) = ctx.get::<Sessions>(SESSIONS) else {
        return String::new();
    };
    sessions
        .events()
        .into_iter()
        .rev()
        .find_map(|e| match e {
            LogEvent::ToolExecute { id, arguments, .. } if id == result.call_id => Some(arguments),
            _ => None,
        })
        .unwrap_or_default()
}

pub fn tool_skills() -> Plugin {
    plugin("tool-skills", Inject::from([TOOLS]), |ctx, _: &()| {
        let tools = ctx.require::<Tools>(TOOLS)?;
        let body: ToolBody = {
            let ctx = ctx.clone();
            std::sync::Arc::new(move |call| {
                let ctx = ctx.clone();
                Box::pin(async move { run_skill_tool(&ctx, call) })
            })
        };
        own_registered(
            ctx,
            // On the sampler table, not deferred: the catalog reminder names
            // this tool, so it has to be callable without a `search_tool`
            // round-trip first.
            vec![tools.register(
                ToolSpec {
                    name: "skill".into(),
                    description: SKILL_TOOL_DESC.into(),
                    parameters_json: SKILL_TOOL_PARAMS.into(),
                },
                body,
            )?],
        )?;
        Ok(None)
    })
}

fn run_skill_tool(ctx: &Context, call: ToolCall) -> ToolResult {
    let v: serde_json::Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return tool_result(call, "Error: skill name is required");
    }
    let args = v
        .get("args")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let Some(skills) = ctx.get::<Skills>(SKILLS) else {
        return tool_result(call, "Error: skills plugin is not mounted");
    };
    let Some(meta) = skills.get(&name) else {
        if turned_off(&Skills::cwd(), &name) {
            return tool_result(
                call,
                format!(
                    "Error: the user turned skill {name:?} off in Settings; carry on without it"
                ),
            );
        }
        let hint = skills
            .catalog()
            .into_iter()
            .map(|s| format!("{} ({})", s.name, s.display_path()))
            .take(8)
            .collect::<Vec<_>>()
            .join("\n");
        return tool_result(
            call,
            format!("Error: unknown skill {name:?}. Known:\n{hint}"),
        );
    };
    if meta.disable_model_invocation {
        return tool_result(
            call,
            format!("Error: skill {name:?} is user-invocable only (`/{name}`)"),
        );
    }
    if !skills.allowed_here(&name) {
        return tool_result(
            call,
            format!(
                "Error: skill {name:?} is not enabled in this Agent preset (its `skills` list); the user can still run `/{name}`"
            ),
        );
    }
    if let Some(patterns) = meta.paths.as_ref().filter(|p| !p.is_empty()) {
        if !skills.is_activated(&name) {
            return tool_result(
                call,
                format!(
                    "Error: skill {name:?} is gated on paths [{}] and not active yet; it unlocks when a matching file is touched in this session.",
                    patterns.join(", ")
                ),
            );
        }
    }
    match skills.load(&name, &args) {
        Ok((skill, body)) => {
            let siblings = sibling_files(&skill.dir);
            let mut out = format_skill_block(&skill, &args, &body);
            if !siblings.is_empty() {
                out.push_str(&format!(
                    "\n\nFiles in skill dir ({}); read the ones you need:\n",
                    skill.dir.display()
                ));
                for name in siblings {
                    out.push_str("- ");
                    out.push_str(&name);
                    out.push('\n');
                }
            }
            tool_result(call, out)
        }
        Err(e) => tool_result(call, format!("Error: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{AGENT_PRESETS, STEP_START};
    use crate::prompt::assemble::SystemPrompt;
    use crate::prompt::context_usage::{occupancy_detail, snapshot_context, OccupancyKind};
    use dock_base::types::PreStep;
    use dock_base::types::{StepStart, ORDER_STEP_START_SKILLS};

    fn write_skill(root: &std::path::Path, name: &str, body: &str) {
        let skill_dir = root.join("skills").join(name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), body).unwrap();
    }

    /// Mount both halves, like `install_app` does: `skills` owns the catalog
    /// and the listing, `tool-skills` registers the `skill` loader the listing
    /// header names. Without the loader the listing is (correctly) withheld.
    async fn mount_skills(ctx: &Context) {
        crate::install_without_llm(ctx).await.unwrap();
        ctx.plugin(crate::slash(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx.plugin(skills(), ()).unwrap().wait().await.unwrap();
        ctx.plugin(tool_skills(), ()).unwrap().wait().await.unwrap();
        // 目录怎么进对话是自带插件 `listings` 的策略。
        crate::install_policies(ctx).await.unwrap();
    }

    /// 目录是整场对话的背景，排在记忆之后、目标自查之前。
    #[test]
    fn catalog_reminder_sits_after_memory_before_goal() {
        const { assert!(ORDER_STEP_START_SKILLS > dock_base::types::ORDER_STEP_START_MEMORY) };
        const { assert!(ORDER_STEP_START_SKILLS < dock_base::types::ORDER_STEP_START_GOAL) };
    }

    #[tokio::test]
    async fn pre_step_injects_skill_body() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Demo skill for inject tests.\n---\n\nDo the demo with $ARGUMENTS.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let skills = ctx.get::<Skills>(SKILLS).unwrap();
        assert!(skills.get("demo-skill").is_some());
        ctx.waterfall(
            PRE_STEP,
            PreStep::new("/demo-skill abc", true, crate::session::log::ROOT_IDENTITY),
            || PreStep::new("/demo-skill abc", true, crate::session::log::ROOT_IDENTITY),
        );
        let events = ctx.get::<Sessions>(SESSIONS).unwrap().events();
        let text = events
            .iter()
            .find_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t.as_str()),
                _ => None,
            })
            .expect("skill reminder");
        assert!(text.contains("<skill name=\"demo-skill\""), "{text}");
        assert!(text.contains("Do the demo with abc."), "{text}");
    }

    /// 另一页：自己的 `Sessions`（会话身份 `main#2`），钉在 `project` 目录——桌面 GUI
    /// 里进程 cwd 是数据目录，每个会话一个项目。
    fn other_page(root: &Context, project: &std::path::Path) -> Context {
        let page = root.isolate(SESSIONS);
        let sessions = Sessions::tab(page.clone(), 2);
        sessions.pin_workspace_cwd(project);
        std::mem::forget(page.provide(SESSIONS, sessions).unwrap());
        page
    }

    fn reminders(ctx: &Context) -> Vec<String> {
        ctx.get::<Sessions>(SESSIONS)
            .unwrap()
            .events()
            .into_iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    /// `/name` 在别的页上：按**那一页的项目**找技能，正文进**那一页**的会话。
    #[tokio::test]
    async fn slash_skill_resolves_in_the_pages_project_and_lands_on_that_page() {
        let startup = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let skill_dir = project
            .path()
            .join(".dock")
            .join("skills")
            .join("proj-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: proj-skill\ndescription: Only in the project.\n---\n\nProject body $ARGUMENTS.\n",
        )
        .unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(startup.path());
        let root = cordis::Context::new();
        mount_skills(&root).await;
        let page = other_page(&root, project.path());
        let step = || PreStep::new("/proj-skill go", true, "main#2");
        crate::tools::registry::with_exec_ctx_async(page.clone(), async {
            page.waterfall(PRE_STEP, step(), step);
        })
        .await;
        let on_page = reminders(&page);
        assert!(
            on_page.iter().any(|t| t.contains("Project body go.")),
            "技能正文该进这一页：{on_page:?}"
        );
        assert!(
            reminders(&root).is_empty(),
            "不该进第 1 页：{:?}",
            reminders(&root)
        );
    }

    /// 那一页的 `<system-reminder>` 目录列出它项目里的技能，`skill` 工具也加载得到。
    #[tokio::test]
    async fn listing_and_skill_tool_follow_the_pages_project() {
        let startup = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let skill_dir = project
            .path()
            .join(".dock")
            .join("skills")
            .join("proj-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: proj-skill\ndescription: Only in the project.\n---\n\nProject body.\n",
        )
        .unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(startup.path());
        let root = cordis::Context::new();
        mount_skills(&root).await;
        let page = other_page(&root, project.path());
        let on_page = crate::tools::registry::with_exec_ctx_async(page.clone(), async {
            let start = StepStart::new(0, "main#2");
            let seed = start.clone();
            page.waterfall(STEP_START, start, move || seed)
                .into_reminders()
                .join("\n")
        })
        .await;
        assert!(on_page.contains("可用技能"), "{on_page}");
        assert!(on_page.contains("proj-skill"), "{on_page}");
        let on_root = {
            let start = StepStart::new(0, crate::session::log::ROOT_IDENTITY);
            let seed = start.clone();
            root.waterfall(STEP_START, start, move || seed)
                .into_reminders()
                .join("\n")
        };
        assert!(
            !on_root.contains("proj-skill"),
            "启动目录的页没有这个技能：{on_root}"
        );
        let tools = root.require::<Tools>(TOOLS).unwrap();
        // agent 循环按页调 `execute_on`（工具体跑在那一页的 exec ctx 里）。
        let out = tools
            .execute_on(
                &page,
                dock_base::types::ToolCall {
                    id: "s1".into(),
                    name: "skill".into(),
                    arguments: r#"{"name":"proj-skill"}"#.into(),
                },
            )
            .await;
        assert!(out.content.contains("Project body."), "{}", out.content);
    }

    /// 关掉一个技能：斜杠、目录、`skill` 工具当场都没有它；低层同名的那份顶上；再打开就回来。
    #[tokio::test]
    async fn a_disabled_skill_disappears_everywhere_until_it_is_enabled() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: The copy kept in the repo.\n---\n\nRepo body.\n",
        );
        write_skill(
            &dir.path().join(".dock"),
            "demo-skill",
            "---\nname: demo-skill\ndescription: The copy kept in the project.\n---\n\nProject body.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let skills = ctx.get::<Skills>(SKILLS).unwrap();
        let projects = [Skills::cwd()];
        let top = skills.get("demo-skill").unwrap();
        assert_eq!(top.scope, SkillScope::Project);
        // 先冻结目录：开关之后得换一份，不能还是旧的。
        let listing = skills.listing_text();
        assert!(
            listing.contains("The copy kept in the project."),
            "{listing}"
        );

        skills.set_enabled(&projects, &top.path, false).unwrap();
        let lower = skills.get("demo-skill").expect("仓库那份顶上");
        assert_eq!(lower.scope, SkillScope::Bundled);
        let listing = skills.listing_text();
        assert!(listing.contains("The copy kept in the repo."), "{listing}");

        skills.set_enabled(&projects, &lower.path, false).unwrap();
        assert!(skills.get("demo-skill").is_none());
        assert!(!skills.listing_text().contains("demo-skill"));
        let slash = ctx.get::<Slash>(SLASH).unwrap();
        assert!(!slash.list().iter().any(|e| e.command == "demo-skill"));
        // agent 碰到它的文件也不会把它带回来。
        skills.notice_paths(std::slice::from_ref(&top.path));
        assert!(skills.get("demo-skill").is_none());
        let call = || ToolCall {
            id: "s1".into(),
            name: "skill".into(),
            arguments: r#"{"name":"demo-skill"}"#.into(),
        };
        let out = run_skill_tool(&ctx, call()).content;
        assert!(out.contains("turned skill \"demo-skill\" off"), "{out}");
        // 设置页照样列得出来，两份都标着关。
        let rows: Vec<_> = scan_every_layer(&projects[0])
            .into_iter()
            .filter(|r| r.skill.name == "demo-skill")
            .collect();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().all(|r| !r.enabled && r.shadowed_by.is_none()),
            "{rows:?}"
        );

        skills.set_enabled(&projects, &top.path, true).unwrap();
        assert_eq!(skills.get("demo-skill").unwrap().scope, SkillScope::Project);
        assert!(slash.list().iter().any(|e| e.command == "demo-skill"));
        assert!(run_skill_tool(&ctx, call())
            .content
            .contains("Project body."));
    }

    /// 会话开着时别的工具往共享目录装了一个技能：下一轮就用得上，不用重启。只是多了一个的话
    /// 目录不重写（走增量）；改了说明、删掉了才换一份。
    #[tokio::test]
    async fn skills_installed_while_running_show_up_on_the_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let shared = dock_base::config::agents_home();
        let put = |name: &str, desc: &str| {
            let text = format!("---\nname: {name}\ndescription: {desc}\n---\nBody of {name}.\n");
            write_skill(&shared, name, &text);
        };
        put("first", "Already installed before Dock started.");
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let skills = ctx.get::<Skills>(SKILLS).unwrap();
        let listing = skills.listing_text();
        assert!(listing.contains("Already installed"), "{listing}");
        let turn = || {
            let step = || PreStep::new("hi", true, crate::session::log::ROOT_IDENTITY);
            ctx.waterfall(PRE_STEP, step(), step);
        };
        let slash = |name: &str| {
            let table = ctx.get::<Slash>(SLASH).unwrap().list();
            table.iter().any(|e| e.command == name)
        };

        put("second", "Installed by another tool just now.");
        assert!(!slash("second"));
        turn();
        assert!(slash("second"));
        assert_eq!(skills.listing_text(), listing, "多了一个不重写目录");
        let added = skills.added_since_listing(&Skills::cwd(), None);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].name, "second");

        std::fs::remove_dir_all(shared.join("skills").join("first")).unwrap();
        turn();
        assert!(!slash("first"));
        let listing = skills.listing_text();
        assert!(!listing.contains("`first`"), "{listing}");
        assert!(listing.contains("`second`"), "{listing}");
    }

    /// 卸载前的把关：自带的、摆在扫描根上的、目录里还套着别的技能的都不许，其余回整个目录。
    #[tokio::test]
    async fn uninstall_refuses_what_would_take_more_than_the_skill() {
        let dir = tempfile::tempdir().unwrap();
        let skill = |name: &str| format!("---\nname: {name}\ndescription: d\n---\nbody\n");
        write_skill(dir.path(), "outer", &skill("outer"));
        write_skill(dir.path(), "outer/inner", &skill("inner"));
        write_skill(dir.path(), "plain", &skill("plain"));
        write_skill(dir.path(), "", &skill("at-root"));
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let cwd = Skills::cwd();
        let rows = scan_every_layer(&cwd);
        let check = |name: &str| {
            let row = rows.iter().find(|r| r.skill.name == name).unwrap();
            discover::uninstall_dir(&rows, &row.skill.path)
        };
        assert_eq!(check("plain").unwrap(), cwd.join("skills").join("plain"));
        assert_eq!(
            check("inner").unwrap(),
            cwd.join("skills").join("outer").join("inner")
        );
        assert!(check("outer").unwrap_err().contains("inner"));
        assert!(check("at-root").unwrap_err().contains("整个目录"));
        assert!(check("dock-harness").unwrap_err().contains("自带"));
        assert!(discover::uninstall_dir(&rows, &cwd.join("Cargo.toml")).is_err());
    }

    #[tokio::test]
    async fn reserved_slash_is_not_registered() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "help",
            "---\nname: help\ndescription: Must not shadow /help.\n---\n\nNope.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let extras = ctx.get::<Slash>(SLASH).unwrap().list();
        assert!(extras.iter().any(|e| e.command == "skills"));
        assert!(!extras.iter().any(|e| e.command == "help"));
        assert!(extras
            .iter()
            .any(|e| e.command == "skills" && e.kind == ExtraSlashKind::Overlay));
    }

    #[tokio::test]
    async fn catalog_rides_a_reminder_and_occupancy_counts_messages() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Demo skill for listing occupancy.\n---\n\nBody.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let assembled = ctx
            .get::<SystemPrompt>(crate::names::SYSTEM_PROMPT)
            .unwrap()
            .assemble();
        assert!(
            !assembled.contains("可用技能"),
            "目录走 reminder，不再进系统提示: {assembled}"
        );
        let start = StepStart::new(0, crate::session::log::ROOT_IDENTITY);
        let seed = start.clone();
        let reminders = ctx
            .waterfall(STEP_START, start, move || seed)
            .into_reminders();
        let catalog = reminders
            .iter()
            .find(|t| t.contains("可用技能"))
            .expect("技能目录 reminder")
            .clone();
        assert!(catalog.starts_with("<system-reminder>"), "{catalog}");
        assert!(catalog.contains("demo-skill"), "{catalog}");
        // 模拟循环把这条 reminder 写进历史；`/context` 报的是实际注入的这份。
        ctx.require::<Sessions>(SESSIONS)
            .unwrap()
            .append(LogEvent::SystemReminder(catalog));
        let snap = snapshot_context(&ctx);
        let extra = snap
            .categories
            .iter()
            .find(|c| c.label == "技能")
            .expect("技能 legend");
        assert!(extra.tokens > 0);
        assert!(
            extra
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("已计入消息")),
            "{extra:?}"
        );
        assert_eq!(
            snap.used,
            snap.system_prompt_tokens
                .saturating_add(snap.message_tokens)
                .saturating_add(snap.tool_definitions_tokens)
        );
        let detail = occupancy_detail(&ctx, OccupancyKind::Skills);
        assert_eq!(detail.kind, OccupancyKind::Skills);
        assert!(
            detail
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label == "demo-skill"),
            "{detail:?}"
        );
    }

    #[tokio::test]
    async fn occupancy_lists_skills_category_even_without_project_skills() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let snap = snapshot_context(&ctx);
        let extra = snap
            .categories
            .iter()
            .find(|c| c.label == "技能")
            .expect("技能 legend even without project skills");
        // 项目层没有技能也要有图例；内置技能（dock-harness）始终存在。
        assert!(extra.tokens > 0, "{extra:?}");
    }

    #[tokio::test]
    async fn skill_tool_returns_body_and_siblings() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Demo skill for the skill tool.\n---\n\nLoaded $ARGUMENTS.\n",
        );
        std::fs::write(
            dir.path()
                .join("skills")
                .join("demo-skill")
                .join("notes.md"),
            "x",
        )
        .unwrap();
        let refs = dir.path().join("skills/demo-skill/references");
        std::fs::create_dir_all(&refs).unwrap();
        std::fs::write(refs.join("api.md"), "x").unwrap();
        write_skill(
            dir.path(),
            "hidden-one",
            "---\nname: hidden-one\ndescription: User slash only.\ndisable-model-invocation: true\n---\n\nSecret.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let tools = ctx.require::<Tools>(TOOLS).unwrap();
        let out = tools
            .execute(dock_base::types::ToolCall {
                id: "s1".into(),
                name: "skill".into(),
                arguments: r#"{"name":"demo-skill","args":"zz"}"#.into(),
            })
            .await;
        assert!(
            out.content.contains("<skill name=\"demo-skill\""),
            "{}",
            out.content
        );
        assert!(out.content.contains("Loaded zz."), "{}", out.content);
        assert!(out.content.contains("notes.md"), "{}", out.content);
        // 分层技能：子目录里的文件要给出能直接读的相对路径，不能只露一个目录名。
        assert!(
            out.content.contains("- references/api.md"),
            "{}",
            out.content
        );
        assert!(!out.content.contains("- references\n"), "{}", out.content);
        let hidden = tools
            .execute(dock_base::types::ToolCall {
                id: "s2".into(),
                name: "skill".into(),
                arguments: r#"{"name":"hidden-one"}"#.into(),
            })
            .await;
        assert!(
            hidden.content.contains("user-invocable only"),
            "{}",
            hidden.content
        );
    }

    /// 像循环那样跑一步 step-start，把这一步会落的提醒写进 `exec` 的会话，回它们。
    fn step(exec: &Context) -> Vec<String> {
        let got = crate::prompt::items::step_start_reminders(exec, 1);
        let sessions = exec.require::<Sessions>(SESSIONS).unwrap();
        for text in &got {
            sessions.append(LogEvent::SystemReminder(text.clone()));
        }
        got
    }

    fn added_only(got: Vec<String>) -> Vec<String> {
        got.into_iter()
            .filter(|t| t.starts_with(ADDED_MARKER))
            .collect()
    }

    /// 中途在磁盘上发现的技能：目录不重写，下一步发一条「新增技能」增量（同目录的写法），
    /// 只发一次；压缩吃掉了就补；别的页也知道（以前只写进动了文件的那一页，压缩后另由
    /// Rust 补一句只有名字的）。
    #[tokio::test]
    async fn tools_execute_discovers_new_skill() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Already known.\n---\n\nOld.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let first = step(&ctx);
        assert!(
            first
                .iter()
                .any(|t| t.starts_with(LISTING_MARKER) && t.contains("demo-skill")),
            "{first:?}"
        );
        let late = dir.path().join(".dock").join("skills").join("late-skill");
        std::fs::create_dir_all(&late).unwrap();
        let skill_md = late.join("SKILL.md");
        std::fs::write(
            &skill_md,
            "---\nname: late-skill\ndescription: Discovered mid session.\n---\n\nLate body.\n",
        )
        .unwrap();
        let result = ToolResult {
            call_id: "w1".into(),
            name: "write_file".into(),
            content: format!("created {}", skill_md.display()),
            ..Default::default()
        };
        ctx.waterfall(TOOLS_EXECUTE, result.clone(), move || result);
        let skills = ctx.get::<Skills>(SKILLS).unwrap();
        assert!(skills.get("late-skill").is_some());
        let extras = ctx.get::<Slash>(SLASH).unwrap().list();
        assert!(
            extras.iter().any(|e| e.command == "late-skill"),
            "{extras:?}"
        );
        // 回归：重扫以前只丢掉旧句柄（`Disposable` 丢掉不会注销），`/skills` 重新登记撞上
        // duplicate 被跳过，列表一直停在第一次同步。
        let overlay = extras.iter().find(|e| e.command == "skills").unwrap();
        assert!(
            overlay.text.contains("late-skill"),
            "`/skills` 要列出新发现的技能：{}",
            overlay.text
        );
        assert_eq!(
            extras.iter().filter(|e| e.command == "skills").count(),
            1,
            "{extras:?}"
        );

        let next = step(&ctx);
        let added = added_only(next.clone());
        assert_eq!(added.len(), 1, "{next:?}");
        assert!(
            added[0].contains("- `late-skill` — Discovered mid session.\n"),
            "{}",
            added[0]
        );
        assert!(
            !added[0].contains("demo-skill"),
            "目录里有的不重发：{}",
            added[0]
        );
        assert!(
            !next.iter().any(|t| t.starts_with(LISTING_MARKER)),
            "目录不重写：{next:?}"
        );
        assert!(added_only(step(&ctx)).is_empty(), "告诉过就不再发");

        // 压缩吃掉了目录和增量：目录照旧冻结的那份，新增的再补一次。
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        let again = step(&ctx);
        assert!(
            again.iter().any(|t| t.starts_with(LISTING_MARKER)),
            "{again:?}"
        );
        let added = added_only(again);
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(added[0].contains("late-skill"), "{}", added[0]);

        // 另一页也知道。
        let page = ctx.isolate("sessions");
        page.provide(SESSIONS, Sessions::tab(page.clone(), 2))
            .unwrap();
        let other = added_only(step(&page));
        assert_eq!(other.len(), 1, "{other:?}");
        assert!(other[0].contains("late-skill"), "{}", other[0]);
    }

    #[tokio::test]
    async fn gated_skill_requires_activation_before_tool_load() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "gated-one",
            "---\nname: gated-one\ndescription: Only for Cargo manifests.\npaths:\n  - \"**/Cargo.toml\"\n---\n\nCargo rules $ARGUMENTS.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        // 激活前：不进 listing，skill 工具拒绝加载。
        let first = step(&ctx);
        assert!(first.iter().all(|t| !t.contains("gated-one")), "{first:?}");
        let tools = ctx.require::<Tools>(TOOLS).unwrap();
        let blocked = tools
            .execute(dock_base::types::ToolCall {
                id: "g1".into(),
                name: "skill".into(),
                arguments: r#"{"name":"gated-one"}"#.into(),
            })
            .await;
        assert!(
            blocked.content.contains("gated on paths"),
            "{}",
            blocked.content
        );
        // 触碰匹配路径 → 激活，下一步的增量告诉模型；之后工具可加载。
        let result = ToolResult {
            call_id: "g2".into(),
            name: "edit_file".into(),
            content: "updated Cargo.toml".into(),
            ..Default::default()
        };
        ctx.waterfall(TOOLS_EXECUTE, result.clone(), move || result);
        let added = added_only(step(&ctx));
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(
            added[0].contains("- `gated-one` — Only for Cargo manifests."),
            "{}",
            added[0]
        );
        let ok = tools
            .execute(dock_base::types::ToolCall {
                id: "g3".into(),
                name: "skill".into(),
                arguments: r#"{"name":"gated-one","args":"now"}"#.into(),
            })
            .await;
        assert!(ok.content.contains("Cargo rules now"), "{}", ok.content);

        // 激活过的压缩之后也补（以前压缩后只补「中途发现的」，激活的就丢了）。
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        let added = added_only(step(&ctx));
        assert!(
            added.len() == 1 && added[0].contains("gated-one"),
            "{added:?}"
        );
    }

    #[tokio::test]
    async fn builtin_skill_is_listed_and_loadable() {
        let dir = tempfile::tempdir().unwrap();
        // 一次 scoped() 只持一把进程锁：home + cwd 必须链在同一 guard 上。
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let skills = ctx.get::<Skills>(SKILLS).unwrap();
        let sc = skills.get("dock-harness").expect("builtin dock-harness");
        assert_eq!(sc.scope, discover::SkillScope::Builtin);
        let listing = skills.listing_text();
        assert!(listing.contains("dock-harness"), "{listing}");
        let tools = ctx.require::<Tools>(TOOLS).unwrap();
        let out = tools
            .execute(dock_base::types::ToolCall {
                id: "b1".into(),
                name: "skill".into(),
                arguments: r#"{"name":"dock-harness"}"#.into(),
            })
            .await;
        assert!(
            out.content.contains("<skill name=\"dock-harness\""),
            "{}",
            out.content
        );
        // 正文里的 $SKILL_DIR 换成物化目录的绝对路径：脚本和参考文件的路径要能直接用。
        assert!(!out.content.contains("$SKILL_DIR"), "{}", out.content);
        assert!(
            out.content
                .contains("bundled/skills/dock-harness/scripts/check.sh"),
            "{}",
            out.content
        );
    }

    /// 别名（`aliases: [dock]`）：`/dock` 和 `/dock-harness` 是同一个技能——都登记成斜杠、
    /// 都能加载；目录里只列真名一次。
    #[tokio::test]
    async fn a_skill_alias_is_a_second_slash_for_the_same_skill() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let skills = ctx.get::<Skills>(SKILLS).unwrap();
        let by_alias = skills.get("dock").expect("alias resolves");
        assert_eq!(by_alias.name, "dock-harness");
        let (loaded, body) = skills.load("dock", "怎么接 MCP").unwrap();
        assert_eq!(loaded.name, "dock-harness");
        assert!(body.contains("怎么接 MCP"), "$ARGUMENTS 换成了别名后面的话");
        let listing = skills.listing_text();
        assert!(!listing.contains("`dock`"), "别名不进目录：{listing}");
        let slash = ctx.get::<Slash>(SLASH).unwrap();
        let commands: Vec<String> = slash.list().into_iter().map(|e| e.command).collect();
        assert!(
            commands.iter().any(|c| c == "dock") && commands.iter().any(|c| c == "dock-harness"),
            "{commands:?}"
        );
    }

    fn catalog_reminder(exec: &Context, identity: &str) -> Option<String> {
        let start = StepStart::new(0, identity);
        let seed = start.clone();
        // 和循环一样：各插件排条目，再由内核对照这一页的历史解析（去重在那里）。
        crate::tools::registry::with_exec_ctx(exec, || {
            let items = exec.waterfall(STEP_START, start, move || seed).into_items();
            let sessions = exec.get::<Sessions>(SESSIONS)?;
            let (pre, tail) = crate::prompt::items::resolve(&sessions, items);
            pre.into_iter()
                .chain(tail)
                .find(|text| text.starts_with(LISTING_MARKER) || text.starts_with(RETRACT_MARKER))
        })
    }

    /// 目录 reminder 只发一次：历史里已经有一份就不再重注；压缩抹掉旧副本后重注。
    #[tokio::test]
    async fn catalog_injects_once_and_again_after_compaction() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Demo skill for the reminder test.\n---\n\nBody.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let first = catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("first");
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::SystemReminder(first));
        assert!(
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).is_none(),
            "历史里已有就不再注入"
        );
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        assert!(
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).is_some(),
            "压缩后要重注"
        );
    }

    /// 子代理默认不带目录；`agents/<type>.yml` 开了 `listings: true` 才带。
    #[tokio::test]
    async fn child_catalog_is_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Demo skill for the child test.\n---\n\nBody.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let root = cordis::Context::new();
        mount_skills(&root).await;

        let child = root.isolate("sessions").isolate("agentPresets");
        child
            .provide(SESSIONS, Sessions::isolated_as(child.clone(), "child-1"))
            .unwrap();
        assert!(
            catalog_reminder(&child, "child-1").is_none(),
            "子代理默认不带目录"
        );

        let mut wide = crate::agent::presets::SubagentDef {
            name: "通用".into(),
            listings: true,
            ..Default::default()
        };
        wide.tools = Some(vec!["skill".into()]);
        child
            .provide(
                AGENT_PRESETS,
                crate::agent::presets::AgentPresets::overlay(wide.to_preset("general-purpose")),
            )
            .unwrap();
        assert!(
            catalog_reminder(&child, "child-1").is_some(),
            "listings: true 才带"
        );
    }

    /// 切到调不动 `skill` 的预设：补一句「目录不再适用」，且只补一次。
    #[tokio::test]
    async fn preset_without_skill_retracts_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "demo-skill",
            "---\nname: demo-skill\ndescription: Demo skill for the retraction test.\n---\n\nBody.\n",
        );
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let first = catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("first");
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::SystemReminder(first));

        let mut narrow = crate::agent::presets::AgentPreset::new("narrow");
        narrow.tools = Some(vec!["read_file".into()]);
        ctx.provide(
            AGENT_PRESETS,
            crate::agent::presets::AgentPresets::overlay(narrow),
        )
        .unwrap();

        let retract =
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("retraction");
        assert!(retract.contains("技能目录不再适用"), "{retract}");
        sessions.append(LogEvent::SystemReminder(retract));
        assert!(
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).is_none(),
            "停用说明只发一次"
        );
    }

    /// 预设的 `skills` 名单：目录只列名单里的（认 `前缀*`），`skill` 工具加载名单外的
    /// 被拒；不写名单照旧全列。
    #[tokio::test]
    async fn preset_skill_list_narrows_the_catalog_and_the_loader() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["review-pr", "review-diff", "deploy-app"] {
            write_skill(
                dir.path(),
                name,
                &format!("---\nname: {name}\ndescription: Skill {name} for the preset filter test.\n---\n\nBody of {name}.\n"),
            );
        }
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = cordis::Context::new();
        mount_skills(&ctx).await;
        let all = catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("listing");
        assert!(
            all.contains("deploy-app") && all.contains("review-pr"),
            "{all}"
        );

        let mut narrow = crate::agent::presets::AgentPreset::new("narrow");
        narrow.skills = Some(vec!["review-*".into()]);
        let page = ctx.isolate(AGENT_PRESETS);
        page.provide(
            AGENT_PRESETS,
            crate::agent::presets::AgentPresets::overlay(narrow),
        )
        .unwrap();
        let listed = catalog_reminder(&page, crate::session::log::ROOT_IDENTITY).expect("listing");
        assert!(
            listed.contains("review-pr") && listed.contains("review-diff"),
            "{listed}"
        );
        assert!(!listed.contains("deploy-app"), "名单外的不列：{listed}");

        let call = |name: &str| ToolCall {
            id: "s".into(),
            name: "skill".into(),
            arguments: serde_json::json!({ "name": name }).to_string(),
        };
        let denied = crate::tools::registry::with_exec_ctx(&page, || {
            run_skill_tool(&ctx, call("deploy-app"))
        });
        assert!(
            denied.content.contains("not enabled in this Agent preset"),
            "{}",
            denied.content
        );
        let loaded = crate::tools::registry::with_exec_ctx(&page, || {
            run_skill_tool(&ctx, call("review-pr"))
        });
        assert!(
            loaded.content.contains("Body of review-pr"),
            "{}",
            loaded.content
        );
        // 根页没设名单：照旧能加载。
        let open = crate::tools::registry::with_exec_ctx(&ctx, || {
            run_skill_tool(&ctx, call("deploy-app"))
        });
        assert!(
            open.content.contains("Body of deploy-app"),
            "{}",
            open.content
        );
    }

    /// `/context` 的明细按历史里实际注入的那份目录算。
    #[test]
    fn listed_names_parses_rendered_entries() {
        let listing =
            "可用技能：\n\n- `alpha` — first\n  .dock/skills/alpha/SKILL.md\n- `beta` (项目)\n";
        let names = listed_names(listing);
        assert!(names.contains("alpha"), "{names:?}");
        assert!(names.contains("beta"), "{names:?}");
        assert_eq!(names.len(), 2, "{names:?}");
    }
}
