//! Named `"status.items"`：插件放在界面上的常驻小状态（`docs/PLUGIN-VIEWS.md` 状态项）。
//!
//! 一项 = 短文字 + 色调，可带一句说明和「点它打开哪个插件面板」。登记的插件卸下时
//! 跟着消失；内容随时可改（`update`）。增删改都发 [`STATUS_CHANGED`]（载荷 id），
//! 终端底栏和网关（推给 GUI）据此重画。
//!
//! 一项分两份：所有会话共用的，和某个会话自己的（按会话 id）。看一个会话时它自己的优先，
//! 没有就用共用的（[`StatusItems::list_for`]）；新写的共用那份盖掉之前各会话自己的。
//!
//! 旧的插槽 `hud: true` 也算状态项：[`StatusItems::list`] 把它们按面板标题 + 正文
//! 第一行转进来，`surface` 指向那个面板。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Inject, Plugin};
use dock_base::view::Tone;
use indexmap::IndexMap;

use crate::host::tui_slots::TuiSlots;
use crate::names::{STATUS_CHANGED, STATUS_ITEMS, TUI_SLOTS};

/// 一个状态项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    pub id: String,
    /// 尽量短：一个词或一个数。
    pub text: String,
    pub tone: Tone,
    pub tooltip: Option<String>,
    /// 点它打开哪个插件面板（`"tui.slots"` 的 id）。
    pub surface: Option<String>,
}

impl StatusItem {
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            tone: Tone::Default,
            tooltip: None,
            surface: None,
        }
    }
}

/// 登记凭据：谁登记的谁才能改、才能删。卸下旧登记不会误删后来别人同 id 的那一项。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StatusToken(u64);

/// 一个 id 的内容。
struct Entry {
    token: StatusToken,
    /// 最近写的那一份，不管是哪个会话的：不说看哪个会话的（老客户端）给它。
    latest: Option<StatusItem>,
    /// 所有会话共用的。
    shared: Option<StatusItem>,
    /// 会话 id → 它自己的。
    own: HashMap<String, StatusItem>,
}

impl Entry {
    /// 写一份，回内容变没变。
    fn put(&mut self, session: Option<&str>, item: StatusItem) -> bool {
        let before = (self.seen(session).cloned(), self.latest.clone());
        match session {
            Some(id) => {
                self.own.insert(id.to_string(), item.clone());
            }
            None => {
                let had_own = !self.own.is_empty();
                self.own.clear();
                self.shared = Some(item.clone());
                if had_own {
                    self.latest = Some(item);
                    return true;
                }
            }
        }
        self.latest = Some(item.clone());
        before != (Some(item.clone()), Some(item))
    }

    /// 某个会话看到的那份；`None` = 不属于任何会话的地方，只看共用的。
    fn seen(&self, session: Option<&str>) -> Option<&StatusItem> {
        session
            .and_then(|id| self.own.get(id))
            .or(self.shared.as_ref())
    }
}

/// Named `"status.items"`。调用点 live-lookup。
#[derive(Clone, Default)]
pub struct StatusItems {
    items: Arc<Mutex<IndexMap<String, Entry>>>,
    next: Arc<AtomicU64>,
    ctx: Option<Context>,
}

/// id 去掉首尾空白、不能为空；文字不能为空（空的「● 」没有意义）。
fn checked(item: StatusItem) -> cordis::Result<StatusItem> {
    let id = item.id.trim().to_string();
    if id.is_empty() {
        return Err(cordis::Error::plugin("状态项 id 不能为空"));
    }
    if item.text.trim().is_empty() {
        return Err(cordis::Error::plugin(format!("状态项 {id} 的文字不能为空")));
    }
    Ok(StatusItem { id, ..item })
}

impl StatusItems {
    fn on(ctx: Context) -> Self {
        Self {
            ctx: Some(ctx),
            ..Self::default()
        }
    }

    fn changed(&self, id: &str) {
        if let Some(ctx) = &self.ctx {
            ctx.emit(STATUS_CHANGED, id.to_string());
        }
    }

    /// 登记一项。同 id 已有（不管是谁的）就失败。凭据用来改 / 删它；`Disposable`
    /// 只注销**这一次**登记——之后别人同 id 再登记的那一项不受影响。
    pub fn register(&self, item: StatusItem) -> cordis::Result<(StatusToken, Disposable)> {
        self.register_in(None, item)
    }

    /// 同 [`Self::register`]，内容只算 `session` 那个会话的（`None` = 所有会话共用）。
    pub fn register_in(
        &self,
        session: Option<&str>,
        item: StatusItem,
    ) -> cordis::Result<(StatusToken, Disposable)> {
        let item = checked(item)?;
        let id = item.id.clone();
        let token = StatusToken(self.next.fetch_add(1, Ordering::Relaxed));
        {
            let mut items = self.items.lock().unwrap();
            if items.contains_key(&id) {
                return Err(cordis::Error::plugin(format!("状态项 {id} 已被登记")));
            }
            let mut entry = Entry {
                token,
                latest: None,
                shared: None,
                own: HashMap::new(),
            };
            entry.put(session, item);
            items.insert(id.clone(), entry);
        }
        self.changed(&id);
        let this = self.clone();
        Ok((
            token,
            Disposable::from_fn(move || {
                this.remove(token, &id);
            }),
        ))
    }

    /// 用凭据改一项的内容（id 不变）。不是这个凭据登记的、或已经没了回 `false`。
    pub fn update(&self, token: StatusToken, item: StatusItem) -> bool {
        self.update_in(None, token, item)
    }

    /// 同 [`Self::update`]，只改 `session` 那个会话的（`None` = 共用的，并盖掉各会话自己的）。
    pub fn update_in(&self, session: Option<&str>, token: StatusToken, item: StatusItem) -> bool {
        let Ok(item) = checked(item) else {
            return false;
        };
        let id = item.id.clone();
        let changed = {
            let mut items = self.items.lock().unwrap();
            match items.get_mut(&id) {
                Some(entry) if entry.token == token => entry.put(session, item),
                _ => return false,
            }
        };
        if changed {
            self.changed(&id);
        }
        true
    }

    /// 用凭据去掉一项。不是这个凭据登记的就不动。
    pub fn remove(&self, token: StatusToken, id: &str) -> bool {
        let id = id.trim();
        let removed = {
            let mut items = self.items.lock().unwrap();
            match items.get(id) {
                Some(entry) if entry.token == token => items.shift_remove(id).is_some(),
                _ => false,
            }
        };
        if removed {
            self.changed(id);
        }
        removed
    }

    /// 从 `session` 那个会话里去掉它看到的那份：有自己的就去掉自己的（退回共用的），
    /// 没有就去掉共用的。别的会话自己的不动。
    pub fn clear_in(&self, session: &str, token: StatusToken, id: &str) -> bool {
        let id = id.trim();
        let cleared = {
            let mut items = self.items.lock().unwrap();
            let Some(entry) = items.get_mut(id).filter(|e| e.token == token) else {
                return false;
            };
            let cleared = entry.own.remove(session).is_some() || entry.shared.take().is_some();
            entry.latest = entry
                .shared
                .clone()
                .or_else(|| entry.own.values().next().cloned());
            if entry.latest.is_none() {
                items.shift_remove(id);
            }
            cleared
        };
        if cleared {
            self.changed(id);
        }
        cleared
    }

    /// 不分会话：每项给最近写的那一份。
    pub fn list(&self) -> Vec<StatusItem> {
        self.collect(|entry| entry.latest.as_ref())
    }

    /// `session`（会话 id）看到的：它自己的优先，没有就用共用的。`None` = 只要共用的
    /// （还没有会话的地方）。
    pub fn list_for(&self, session: Option<&str>) -> Vec<StatusItem> {
        self.collect(|entry| entry.seen(session))
    }

    /// 登记的，加上 `hud: true` 的插槽（`surface` 指向它自己）。
    fn collect(&self, pick: impl Fn(&Entry) -> Option<&StatusItem>) -> Vec<StatusItem> {
        let (taken, mut out): (Vec<String>, Vec<Option<StatusItem>>) = self
            .items
            .lock()
            .unwrap()
            .iter()
            .map(|(id, entry)| (id.clone(), pick(entry).cloned()))
            .unzip();
        let mut out: Vec<StatusItem> = out.drain(..).flatten().collect();
        let slots = self
            .ctx
            .as_ref()
            .and_then(|ctx| ctx.get::<TuiSlots>(TUI_SLOTS));
        if let Some(slots) = slots {
            for (id, line) in slots.hud_lines() {
                // 登记过同 id 的就用登记的。
                if taken.contains(&id) {
                    continue;
                }
                out.push(StatusItem {
                    surface: Some(id.clone()),
                    tooltip: slots.title(&id),
                    ..StatusItem::new(id, line)
                });
            }
        }
        out
    }
}

pub fn status_items() -> Plugin {
    plugin("status-items", Inject::new(), |ctx, _: &()| {
        Ok(Some(
            ctx.provide(STATUS_ITEMS, StatusItems::on(ctx.clone()))?,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::tui_slots::{tui_slots, SlotHandler, SlotKeyResult};

    struct Hud;
    impl SlotHandler for Hud {
        fn title(&self) -> String {
            "便签".into()
        }
        fn hud(&self) -> bool {
            true
        }
        fn render(&self) -> String {
            "3 条\n第二行".into()
        }
        fn on_key(&self, _key: &str) -> SlotKeyResult {
            SlotKeyResult::Keep
        }
    }

    /// 登记、改、注销都发 `status/changed`；`hud` 插槽按第一行转成状态项、点它开那个面板。
    #[tokio::test]
    async fn items_change_and_hud_slots_join_the_list() {
        let root = Context::new();
        for p in [tui_slots(), status_items()] {
            root.plugin(p, ()).unwrap().wait().await.unwrap();
        }
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let _l = root
            .on(STATUS_CHANGED, move |id: &String| {
                log.lock().unwrap().push(id.clone())
            })
            .unwrap();
        let status = root.get::<StatusItems>(STATUS_ITEMS).unwrap();
        let (token, d) = status
            .register(StatusItem {
                tone: Tone::Accent,
                ..StatusItem::new(" deploy ", "部署中 60%")
            })
            .unwrap();
        assert!(status.register(StatusItem::new("deploy", "x")).is_err());
        assert!(status.register(StatusItem::new("blank", "  ")).is_err());
        assert!(status.update(
            token,
            StatusItem {
                tone: Tone::Success,
                ..StatusItem::new("deploy", "已部署")
            }
        ));
        assert!(
            status.update(
                token,
                StatusItem {
                    tone: Tone::Success,
                    ..StatusItem::new(" deploy", "已部署")
                }
            ),
            "内容没变也算成功（id 照样去空白）"
        );
        assert!(!status.update(token, StatusItem::new("nope", "x")));

        let slots = root.get::<TuiSlots>(TUI_SLOTS).unwrap();
        let _hud = slots.register("memo".into(), Arc::new(Hud)).unwrap();
        let list = status.list();
        assert_eq!(list[0].text, "已部署");
        assert_eq!(list[0].tone, Tone::Success);
        assert_eq!(list[1].id, "memo");
        assert_eq!(list[1].text, "3 条");
        assert_eq!(list[1].surface.as_deref(), Some("memo"));

        d.dispose_sync();
        assert_eq!(status.list().len(), 1);
        assert_eq!(*seen.lock().unwrap(), vec!["deploy", "deploy", "deploy"]);
    }

    /// 各看各的：会话自己的优先、互不影响；共用的那份给没有自己的会话，新写共用的就盖掉全部。
    #[tokio::test]
    async fn each_session_sees_its_own_text() {
        let root = Context::new();
        root.plugin(status_items(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let status = root.get::<StatusItems>(STATUS_ITEMS).unwrap();
        let see = |session: Option<&str>| {
            status
                .list_for(session)
                .into_iter()
                .map(|i| i.text)
                .collect::<Vec<_>>()
        };
        let item = |text: &str| StatusItem::new("cache", text);
        let (token, _keep) = status.register_in(Some("a"), item("缓存 82%")).unwrap();
        assert_eq!(see(Some("a")), ["缓存 82%"]);
        assert!(see(Some("b")).is_empty(), "别的会话看不到 a 的");
        assert!(see(None).is_empty());

        assert!(status.update_in(Some("b"), token, item("缓存 12%")));
        assert_eq!(see(Some("a")), ["缓存 82%"]);
        assert_eq!(see(Some("b")), ["缓存 12%"]);
        assert_eq!(status.list()[0].text, "缓存 12%", "不分会话 = 最近写的");

        // 没有自己的、也没有共用的：什么都不动。
        assert!(!status.clear_in("c", token, "cache"));
        assert!(status.clear_in("b", token, "cache"));
        assert!(see(Some("b")).is_empty());
        assert_eq!(see(Some("a")), ["缓存 82%"]);

        assert!(status.update(token, item("已停用")));
        for session in [Some("a"), Some("b"), Some("c"), None] {
            assert_eq!(see(session), ["已停用"], "{session:?}");
        }
        // 去掉自己的就退回共用的；去掉最后一份，整项没了。
        assert!(status.update_in(Some("a"), token, item("缓存 90%")));
        assert!(status.clear_in("a", token, "cache"));
        assert_eq!(see(Some("a")), ["已停用"]);
        assert!(status.clear_in("a", token, "cache"));
        assert!(status.list().is_empty());
        assert!(!status.update(token, item("x")), "没了就要重新登记");
    }

    /// 归属：别人拿不到凭据就改不了、删不了；旧登记卸下不会误删后来同 id 的那一项。
    #[tokio::test]
    async fn items_belong_to_whoever_registered_them() {
        let root = Context::new();
        root.plugin(status_items(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let status = root.get::<StatusItems>(STATUS_ITEMS).unwrap();
        let (a, a_dispose) = status.register(StatusItem::new("x", "A 的")).unwrap();
        let (b_other, _keep) = status.register(StatusItem::new("y", "B 的")).unwrap();
        assert!(!status.update(b_other, StatusItem::new("x", "B 改的")));
        assert!(!status.remove(b_other, "x"));
        assert!(status.remove(a, "x"));
        let (b, _b_keep) = status.register(StatusItem::new("x", "B 的")).unwrap();
        a_dispose.dispose_sync();
        let x = status
            .list()
            .into_iter()
            .find(|i| i.id == "x")
            .expect("B 的还在");
        assert_eq!(x.text, "B 的");
        assert!(status.update(b, StatusItem::new("x", "B 改的")));
    }
}
