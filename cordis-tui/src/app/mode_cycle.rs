//! Shift+Tab 在权限档位间轮换：询问 → 智能授权 → 始终允许 → 询问。
//!
//! 照 Grok `dispatch_cycle_mode_inner`（Auto 关着），加上 Dock 的智能授权。计划模式已删。

use cordis_spine::PermissionMode;

/// 下一档和切换后闪一下的提示。
pub fn cycle_session_mode(perm: PermissionMode) -> (PermissionMode, &'static str) {
    match perm {
        PermissionMode::Ask => (PermissionMode::Smart, "模式：智能授权"),
        PermissionMode::Smart => (PermissionMode::Allow, "模式：始终允许"),
        PermissionMode::Allow => (PermissionMode::Ask, "模式：询问"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_goes_ask_smart_allow() {
        let mut state = PermissionMode::Ask;
        for (perm, flash) in [
            (PermissionMode::Smart, "模式：智能授权"),
            (PermissionMode::Allow, "模式：始终允许"),
            (PermissionMode::Ask, "模式：询问"),
        ] {
            let (m, f) = cycle_session_mode(state);
            assert_eq!((m, f), (perm, flash));
            state = m;
        }
    }
}
