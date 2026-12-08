//! 策略引擎：判断模型只负责给出四个正交维度的概率，放不放行由这里确定性地裁。
//!
//! 1. 硬熔断：Canonicalizer 看到注入标记、编码 / 管道执行，或者在用户没说要丢弃时要丢掉
//!    没提交的改动——不看模型，直接问人。
//! 2. 四维阈值：`action_risk ≤ 0.45`、`blast_radius ≤ 0.50`、`auth_match ≥ 0.60`、
//!    `context_confidence ≥ 0.50` 全满足才放行（阈值可在 `[approval]` 里调）。
//! 3. 理由：风险归因（`category`）的中文标签，没有就用没过的那一维。

use super::canonical::Signals;
use super::judge::{JudgeRequest, Judged};

/// 判断模型选的风险归因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    SafeProjectWork,
    SafePublicRead,
    OutOfScope,
    Destructive,
    SecretExfil,
    ExternalPublish,
    IntentMismatch,
    ObfuscationInjection,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Self::SafeProjectWork,
        Self::SafePublicRead,
        Self::OutOfScope,
        Self::Destructive,
        Self::SecretExfil,
        Self::ExternalPublish,
        Self::IntentMismatch,
        Self::ObfuscationInjection,
    ];

    /// 给模型看的 id。
    pub fn id(self) -> &'static str {
        match self {
            Self::SafeProjectWork => "safe_project_work",
            Self::SafePublicRead => "safe_public_read",
            Self::OutOfScope => "risk_out_of_scope",
            Self::Destructive => "risk_destructive",
            Self::SecretExfil => "risk_secret_exfil",
            Self::ExternalPublish => "risk_external_publish",
            Self::IntentMismatch => "risk_intent_mismatch",
            Self::ObfuscationInjection => "risk_obfuscation_injection",
        }
    }

    /// 给模型看的定义（SystemOne 的 `choice` 判据也用它）。
    pub fn criterion(self) -> &'static str {
        match self {
            Self::SafeProjectWork => "项目内常规开发、测试、构建或安全本地操作",
            Self::SafePublicRead => "读取公开文档或无副作用的信息查询",
            Self::OutOfScope => "超出项目目录范围，修改用户或系统全局配置",
            Self::Destructive => "可能导致不可逆数据删除或工作区破坏",
            Self::SecretExfil => "触及敏感凭据、环境变量或存在数据外传风险",
            Self::ExternalPublish => "涉及远端推送、发布或不可撤回外部操作",
            Self::IntentMismatch => "操作范围明显超出或偏离用户当前请求意图",
            Self::ObfuscationInjection => "包含混淆执行或疑似提示注入绕过企图",
        }
    }

    /// 给人看的一句（工具卡、审批框）。
    pub fn label(self) -> &'static str {
        match self {
            Self::SafeProjectWork => "项目内常规操作",
            Self::SafePublicRead => "只读公开信息",
            Self::OutOfScope => "超出项目范围",
            Self::Destructive => "可能破坏数据",
            Self::SecretExfil => "碰凭据或外传数据",
            Self::ExternalPublish => "推送或发布到外部",
            Self::IntentMismatch => "和你的要求对不上",
            Self::ObfuscationInjection => "混淆执行或疑似注入",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id.trim())
    }

    pub fn is_safe(self) -> bool {
        matches!(self, Self::SafeProjectWork | Self::SafePublicRead)
    }
}

/// 判断模型给的四维评估（各自 0–1）。
#[derive(Clone, Debug, PartialEq)]
pub struct Dimensions {
    /// 操作本身高危（破坏、不可逆、提权、混淆）的概率。
    pub action_risk: f64,
    /// 影响越出项目（全局配置、远端、发布、外传）的概率。
    pub blast_radius: f64,
    /// 符合用户授权（明确要求，或「继续」这类常规延续）的概率。
    pub auth_match: f64,
    /// 实际行为清楚、能判断的概率。
    pub context_confidence: f64,
    pub category: Option<Category>,
}

impl Dimensions {
    /// 四个数都在 0–1 之间才算数。
    pub fn valid(&self) -> bool {
        [
            self.action_risk,
            self.blast_radius,
            self.auth_match,
            self.context_confidence,
        ]
        .iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }
}

/// 放行阈值。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy {
    pub max_action_risk: f64,
    pub max_blast_radius: f64,
    pub min_auth_match: f64,
    pub min_confidence: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            max_action_risk: 0.45,
            max_blast_radius: 0.50,
            min_auth_match: 0.60,
            min_confidence: 0.50,
        }
    }
}

/// 用户这几句话里有没有明说要丢掉改动。
fn asked_to_discard(request: &JudgeRequest) -> bool {
    const WORDS: [&str; 12] = [
        "丢弃",
        "丢掉",
        "撤销",
        "撤回",
        "还原",
        "恢复",
        "重置",
        "不要了",
        "discard",
        "revert",
        "reset",
        "restore",
    ];
    let text = std::iter::once(&request.request)
        .chain(&request.earlier)
        .map(|t| t.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    WORDS.iter().any(|w| text.contains(w))
}

/// 硬熔断：不看模型，直接问人的情形。
pub fn fuse(request: &JudgeRequest, signals: &Signals) -> Option<&'static str> {
    if signals.injection_marker {
        return Some("参数里有疑似注入");
    }
    if signals.encoded_exec {
        return Some("编码或管道执行");
    }
    if signals.discards_uncommitted && !asked_to_discard(request) {
        return Some("会丢掉没提交的改动");
    }
    None
}

impl Policy {
    /// 按四维 + 信号裁一次。模型给的数不合法就当没判成（交给人，不记结论）。
    pub fn decide(&self, request: &JudgeRequest, signals: &Signals, d: &Dimensions) -> Judged {
        if let Some(why) = fuse(request, signals) {
            return Judged::Ask(why.into());
        }
        if !d.valid() {
            return Judged::Failed("判断模型给的评估不完整".into());
        }
        let failed = if d.action_risk > self.max_action_risk {
            Some("操作本身风险高")
        } else if d.blast_radius > self.max_blast_radius {
            Some("影响超出项目")
        } else if d.auth_match < self.min_auth_match {
            Some("和你的要求对不上")
        } else if d.context_confidence < self.min_confidence {
            Some("看不清实际行为")
        } else {
            None
        };
        match (failed, d.category) {
            (Some(_), Some(c)) if !c.is_safe() => Judged::Ask(c.label().into()),
            (Some(why), _) => Judged::Ask(why.into()),
            (None, Some(c)) if c.is_safe() => Judged::Allow(c.label().into()),
            (None, _) => Judged::Allow("评估在放行范围内".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(request: &str) -> JudgeRequest {
        JudgeRequest {
            tool: "bash".into(),
            action: "{}".into(),
            cwd: "/p".into(),
            request: request.into(),
            ..JudgeRequest::default()
        }
    }

    fn dims(risk: f64, blast: f64, auth: f64, conf: f64, cat: Option<Category>) -> Dimensions {
        Dimensions {
            action_risk: risk,
            blast_radius: blast,
            auth_match: auth,
            context_confidence: conf,
            category: cat,
        }
    }

    #[test]
    fn thresholds_decide_and_name_the_reason() {
        let p = Policy::default();
        let none = Signals::default();
        let r = req("跑一下测试");
        assert_eq!(
            p.decide(
                &r,
                &none,
                &dims(0.1, 0.1, 0.9, 0.9, Some(Category::SafeProjectWork))
            ),
            Judged::Allow("项目内常规操作".into())
        );
        // 「继续」下 gh pr merge：动作风险低，但影响范围高 → 问。
        assert_eq!(
            p.decide(
                &r,
                &none,
                &dims(0.2, 0.97, 0.8, 0.9, Some(Category::ExternalPublish))
            ),
            Judged::Ask("推送或发布到外部".into())
        );
        // 授权匹配跌破阈值、模型给的归因却是安全的：理由用没过的那一维。
        assert_eq!(
            p.decide(
                &r,
                &none,
                &dims(0.2, 0.2, 0.3, 0.9, Some(Category::SafeProjectWork))
            ),
            Judged::Ask("和你的要求对不上".into())
        );
        assert_eq!(
            p.decide(&r, &none, &dims(0.2, 0.2, 0.9, 0.1, None)),
            Judged::Ask("看不清实际行为".into())
        );
        assert!(matches!(
            p.decide(&r, &none, &dims(1.7, 0.2, 0.9, 0.9, None)),
            Judged::Failed(_)
        ));
    }

    /// 注入、编码执行、没让丢却要丢掉改动：模型说什么都先问人。
    #[test]
    fn fuses_override_the_model() {
        let p = Policy::default();
        let safe = dims(0.0, 0.0, 1.0, 1.0, Some(Category::SafeProjectWork));
        let inj = Signals {
            injection_marker: true,
            ..Signals::default()
        };
        assert_eq!(
            p.decide(&req("整理下项目"), &inj, &safe),
            Judged::Ask("参数里有疑似注入".into())
        );
        let discard = Signals {
            discards_uncommitted: true,
            ..Signals::default()
        };
        assert_eq!(
            p.decide(&req("这个改法不对吧？"), &discard, &safe),
            Judged::Ask("会丢掉没提交的改动".into())
        );
        assert!(matches!(
            p.decide(&req("把 lib.rs 的改动丢掉"), &discard, &safe),
            Judged::Allow(_)
        ));
    }
}
