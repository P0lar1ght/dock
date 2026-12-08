//! 智能授权：权限的第三档（询问 / **智能授权** / 始终允许）的引擎。
//!
//! 要过权限门的调用在这一档下分三层：
//! 1. [`rules`]：固定规则。只读命令、项目里的编辑直接放行；硬清单上的一定问人。
//! 2. [`judge`]：规则拿不准的交给判断模型，它说安全才放行；说有风险、或者没判成，就问人。
//! 3. 人。「始终允许 / 始终拒绝」过的照旧算数。
//!
//! 判断模型怎么采样由宿主决定（实现 [`Judge`]）：`X` 是宿主给判断模型的执行上下文
//! （Dock 是发起调用的 `cordis::Context`），这里只管按页记住结论。

pub mod canonical;
pub mod judge;
pub mod policy;
pub mod rules;
pub mod systemone;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

pub use canonical::{canonicalize, Signals};
pub use judge::{conclude, JudgeRequest, Judged, Reply, JUDGE_TIMEOUT};
pub use policy::{Category, Dimensions, Policy};
pub use rules::{classify, Rule};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 同一页记住的结论最多这么多条，满了整个清掉重来。
const CACHE_MAX: usize = 512;

/// 判断模型。`exec` 是宿主的执行上下文。
pub trait Judge<X: ?Sized>: Send + Sync {
    fn judge<'a>(&'a self, exec: &'a X, request: &'a JudgeRequest) -> BoxFuture<'a, Judged>;
}

/// 判断模型 + 按页记住的结论（同一页里一模一样的操作不再判）。
pub struct ApprovalJudge<X: ?Sized> {
    judge: Arc<dyn Judge<X>>,
    cache: Mutex<HashMap<String, Judged>>,
}

impl<X: ?Sized + 'static> ApprovalJudge<X> {
    pub fn with(judge: Arc<dyn Judge<X>>) -> Self {
        Self {
            judge,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// 按脚本判（测试、嵌入方）。
    pub fn scripted(f: impl Fn(&JudgeRequest) -> Judged + Send + Sync + 'static) -> Self {
        Self::with(Arc::new(Scripted(f)))
    }

    /// 判一次。`page` 是会话身份：结论按页记，别的页同样的操作照样再判。
    pub async fn judge(&self, exec: &X, page: &str, request: JudgeRequest) -> Judged {
        // 用户的要求也在键里：同一页换了提问，同样的操作要按新的要求再判。
        let key = format!(
            "{page}\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
            request.tool,
            request.cwd.display(),
            request.action,
            request.intent_key()
        );
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let verdict = self.judge.judge(exec, &request).await;
        if !matches!(verdict, Judged::Failed(_)) {
            let mut cache = self.cache.lock().unwrap();
            if cache.len() >= CACHE_MAX {
                cache.clear();
            }
            cache.insert(key, verdict.clone());
        }
        verdict
    }
}

struct Scripted<F>(F);

impl<X: ?Sized, F> Judge<X> for Scripted<F>
where
    F: Fn(&JudgeRequest) -> Judged + Send + Sync,
{
    fn judge<'a>(&'a self, _exec: &'a X, request: &'a JudgeRequest) -> BoxFuture<'a, Judged> {
        let verdict = (self.0)(request);
        Box::pin(async move { verdict })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 同一页里一模一样的操作只判一次；没判成的不记，下次再判；别的页另判。
    #[tokio::test]
    async fn verdicts_are_remembered_per_page_and_failures_are_not() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let judge = ApprovalJudge::<()>::scripted(move |req| {
            seen.fetch_add(1, Ordering::SeqCst);
            if req.action.contains("flaky") {
                Judged::Failed("超时".into())
            } else {
                Judged::Allow("跑测试".into())
            }
        });
        let ctx = ();
        let req = |action: &str| JudgeRequest {
            tool: "bash".into(),
            action: action.into(),
            cwd: "/p".into(),
            ..JudgeRequest::default()
        };
        for _ in 0..3 {
            assert_eq!(
                judge.judge(&ctx, "main", req("cargo test")).await,
                Judged::Allow("跑测试".into())
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        judge.judge(&ctx, "main#2", req("cargo test")).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "别的页另判");
        judge.judge(&ctx, "main", req("flaky")).await;
        judge.judge(&ctx, "main", req("flaky")).await;
        assert_eq!(calls.load(Ordering::SeqCst), 4, "没判成的不记");
        let asked_again = JudgeRequest {
            request: "这次只看看，别改东西".into(),
            ..req("cargo test")
        };
        judge.judge(&ctx, "main", asked_again).await;
        assert_eq!(calls.load(Ordering::SeqCst), 5, "换了提问另判");
    }
}
