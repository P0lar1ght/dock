//! Rhai 宿主的扩展点：spine 之外的 crate（如 `dock-orchestrator` 的多会话原语）往插件的 `host`
//! 上加函数。依赖方向不变——扩展方依赖 spine，spine 不知道扩展方是谁，只在每次跑插件时
//! live-lookup `"rhaiExtensions"`，把登记的函数注册进那个插件的引擎。
//!
//! 扩展函数的第一个参数是 [`RhaiHost`]（脚本里的 `host`），经它拿插件 id、插件 ctx、
//! 「这段代码在替哪一页跑」和跟着插件生命周期走的清理。

use std::sync::{Arc, Mutex};

use cordis::{Context, Disposable};

pub use super::rhai_host::RhaiHost;

/// 往引擎上登记函数（`engine.register_fn("name", |host: &mut RhaiHost, ...| ...)`）。
pub type Register = Arc<dyn Fn(&mut rhai::Engine) + Send + Sync>;

/// 一组扩展：登记函数 + `cordis_inspect builtins` 里的说明（名字、用途、签名）。
#[derive(Clone)]
pub struct RhaiExtension {
    pub register: Register,
    pub builtins: Vec<(String, String, Vec<String>)>,
}

/// Named `"rhaiExtensions"`：登记过的扩展。挂在根上，扩展方 `add`，跑插件时读。
#[derive(Clone, Default)]
pub struct RhaiExtensions {
    inner: Arc<Mutex<Vec<(u64, RhaiExtension)>>>,
    next: Arc<std::sync::atomic::AtomicU64>,
}

impl RhaiExtensions {
    /// 登记一组扩展；回的 Disposable 撤掉它（之后新跑的插件就没有这些函数了）。
    pub fn add(&self, ext: RhaiExtension) -> Disposable {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.lock().unwrap().push((id, ext));
        let inner = self.inner.clone();
        Disposable::from_fn(move || {
            inner.lock().unwrap().retain(|(i, _)| *i != id);
        })
    }

    pub(crate) fn apply(&self, engine: &mut rhai::Engine) {
        for (_, ext) in self.inner.lock().unwrap().iter() {
            (ext.register)(engine);
        }
    }

    pub(crate) fn builtins(&self) -> Vec<(String, String, Vec<String>)> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, e)| e.builtins.clone())
            .collect()
    }
}

/// 挂 `"rhaiExtensions"`（空的）。
pub fn rhai_extensions() -> cordis::Plugin {
    cordis::plugin("rhai-extensions", cordis::Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(
            crate::names::RHAI_EXTENSIONS,
            RhaiExtensions::default(),
        )?))
    })
}

/// 这棵树上登记过的扩展说明（`cordis_inspect builtins` 用）。
pub fn extension_builtins(ctx: &Context) -> Vec<String> {
    ctx.get::<RhaiExtensions>(crate::names::RHAI_EXTENSIONS)
        .map(|e| e.builtins())
        .unwrap_or_default()
        .into_iter()
        .flat_map(|(name, purpose, sigs)| {
            let mut lines = vec![format!("- {name} — {purpose}")];
            lines.extend(sigs.into_iter().map(|s| format!("    {s}")));
            lines
        })
        .collect()
}
