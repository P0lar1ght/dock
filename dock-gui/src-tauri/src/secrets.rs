//! 远程连接的密钥：设备令牌、SSH 密码。只进 macOS 钥匙串，不落盘、不进前端存储。
//!
//! - 全部连接共用一条：service `Dock`，account `device-tokens`，
//!   密码是 `{"tokens":{连接 id: 令牌},"passwords":{连接 id: SSH 密码}}`。
//!   启动后第一次要用时读这一次（授权一次），之后都从进程缓存里拿。
//! - 只有读密码要钥匙串放行（会弹授权框）。写、删、看在不在都不读密码：
//!   keyring 的 `set_password` / `delete_credential` 会先连密码带条目引用一起读一遍，
//!   在没被信任的构建上每写一次都多弹框，所以这里直接调 Security 框架。
//! - 改名前 service 是 `dock-gui`：新的那条还没有时读旧总账（弹一次框）搬过来、删掉旧的。
//! - 更早一条连接一条记录（service `dock-gui`，account 是连接 id）。读总账时把它们收进来、写回总账再删掉；
//!   中途失败什么都不改，下次从头再收，不留半截。
//! - 用户在授权框点了拒绝（或读失败）：记下来，之后直接回同一个错误，不再弹框。
//!   启动时并行连的几条连接不会各弹一次。用户主动重连 / 保存连接时清掉（`retry`）。
//! - 屏幕还没亮（暗唤醒）出不了框：不记，下次再试。
//! - 授权框只为「这条记录不是当前这个程序建的」而弹（开发构建每编译一次身份就变）。
//!   所以先不许弹框试读一次；读不了才正常读（弹这一次），读到后由当前程序删掉重建，
//!   记录归了当前程序，同一个构建以后启动不再问——点「允许」输一次密码就够，
//!   不用点「始终允许」（ad-hoc 签名的程序点它还要再输一次密码改分区列表）。
//!   写入也是删掉重建，不在别的程序建的记录上原地改。删、建都不要授权（实测）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::remote::FATAL;

const SERVICE: &str = "Dock";
/// 改名前的 service：读到就搬进 `SERVICE`（弹一次框），再删掉。
const OLD_SERVICE: &str = "dock-gui";
/// 总账那一条。账户名故意不像连接 id（`r…`），迁移时不会和旧记录撞上。
const ACCOUNT: &str = "device-tokens";

/// 读到的一条。`asked` = 这次弹了授权框（记录不信任当前程序）。
pub struct Found {
    pub text: String,
    pub asked: bool,
}

/// 钥匙串的四个动作。只有 `read` 会让系统弹授权框。错误带 `[fatal] ` 前缀 = 再试也没用。
/// `write` 写出来的记录归当前程序（以后读它不弹框）。
pub trait Keychain: Send + Sync {
    fn read(&self, account: &str) -> Result<Option<Found>, String>;
    fn exists(&self, account: &str) -> Result<bool, String>;
    fn write(&self, account: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vault {
    #[serde(default)]
    pub tokens: HashMap<String, String>,
    #[serde(default)]
    pub passwords: HashMap<String, String>,
}

impl Vault {
    fn is_empty(&self) -> bool {
        self.tokens.is_empty() && self.passwords.is_empty()
    }

    fn drop_blank(mut self) -> Self {
        self.tokens.retain(|_, v| !v.is_empty());
        self.passwords.retain(|_, v| !v.is_empty());
        self
    }
}

/// 总账的文本。也认上一版的平铺写法 `{连接 id: 令牌}`。坏了当空的。
pub fn parse_vault(text: &str) -> Vault {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vault::default();
    };
    let nested = value
        .as_object()
        .is_some_and(|o| o.contains_key("tokens") || o.contains_key("passwords"));
    let vault = if nested {
        serde_json::from_value::<Vault>(value).unwrap_or_default()
    } else {
        Vault {
            tokens: serde_json::from_value(value).unwrap_or_default(),
            passwords: HashMap::new(),
        }
    };
    vault.drop_blank()
}

#[derive(Default)]
struct State {
    loaded: bool,
    /// 上次读总账的不可重试失败（被拒、读坏了）。有值就直接回它，不再弹框。
    failed: Option<String>,
    vault: Vault,
    /// 总账没读到时删掉的连接：读到后再从总账里拿掉。
    forgotten: HashSet<String>,
}

#[derive(Clone)]
pub struct Secrets {
    chain: Arc<dyn Keychain>,
    /// 旧 service 下的记录（改名前的总账、更早的一条连接一条）。`None` = 和 `chain` 同一处。
    old: Option<Arc<dyn Keychain>>,
    state: Arc<Mutex<State>>,
}

impl Default for Secrets {
    fn default() -> Self {
        Self {
            chain: Arc::new(SystemKeychain(SERVICE)),
            old: Some(Arc::new(SystemKeychain(OLD_SERVICE))),
            state: Arc::default(),
        }
    }
}

impl Secrets {
    #[cfg(test)]
    pub fn new(chain: Arc<dyn Keychain>) -> Self {
        Self {
            chain,
            old: None,
            state: Arc::default(),
        }
    }

    fn old(&self) -> &dyn Keychain {
        self.old.as_deref().unwrap_or(self.chain.as_ref())
    }

    /// `known` 是名单里的连接 id：只在第一次读总账时用来收旧记录。
    pub fn token(&self, id: &str, known: &[String]) -> Result<Option<String>, String> {
        let mut state = self.lock();
        self.ensure(&mut state, known)?;
        Ok(state.vault.tokens.get(id).cloned())
    }

    pub fn password(&self, id: &str, known: &[String]) -> Result<Option<String>, String> {
        let mut state = self.lock();
        self.ensure(&mut state, known)?;
        Ok(state.vault.passwords.get(id).cloned())
    }

    /// 改总账：先确保读过，改一份副本，变了才写回；写成功才换进缓存。
    pub fn update(&self, known: &[String], edit: impl FnOnce(&mut Vault)) -> Result<(), String> {
        let mut state = self.lock();
        self.ensure(&mut state, known)?;
        let mut next = state.vault.clone();
        edit(&mut next);
        let next = next.drop_blank();
        if next != state.vault {
            persist(self.chain.as_ref(), &next)?;
            state.vault = next;
        }
        Ok(())
    }

    /// 删连接时调：拿掉它的令牌和密码。总账这会儿读不到就记下，读到时再删。
    pub fn forget(&self, id: &str, known: &[String]) {
        let removed = self.update(known, |v| {
            v.tokens.remove(id);
            v.passwords.remove(id);
        });
        if removed.is_err() {
            self.lock().forgotten.insert(id.to_string());
        }
        // 旧版那条单独的记录（还没迁过的话）。
        let _ = self.old().delete(id);
    }

    /// 用户主动重连 / 改了连接：允许再问一次钥匙串。
    pub fn retry(&self) {
        self.lock().failed = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ensure(&self, state: &mut State, known: &[String]) -> Result<(), String> {
        if state.loaded {
            return Ok(());
        }
        if let Some(e) = &state.failed {
            return Err(e.clone());
        }
        let mut vault = match load(self.chain.as_ref(), self.old.as_deref(), known) {
            Ok(vault) => vault,
            Err(e) => {
                if e.starts_with(FATAL) {
                    state.failed = Some(e.clone());
                }
                return Err(e);
            }
        };
        if !state.forgotten.is_empty() {
            let before = vault.clone();
            for id in &state.forgotten {
                vault.tokens.remove(id);
                vault.passwords.remove(id);
            }
            if vault != before && persist(self.chain.as_ref(), &vault).is_err() {
                vault = before;
            } else {
                state.forgotten.clear();
            }
        }
        state.vault = vault;
        state.loaded = true;
        Ok(())
    }
}

/// 读总账，顺手把旧的收进来：旧 service 下的总账、更早的一条连接一条。
/// 任何一步失败都整体放弃（不写不删），下次从头来。
fn load(
    chain: &dyn Keychain,
    old: Option<&dyn Keychain>,
    known: &[String],
) -> Result<Vault, String> {
    let mut moved = false;
    let (mut vault, reown) = match chain.read(ACCOUNT)? {
        Some(found) => (parse_vault(&found.text), found.asked),
        None => match old.map(|o| o.read(ACCOUNT)).transpose()?.flatten() {
            Some(found) => {
                moved = true;
                (parse_vault(&found.text), false)
            }
            None => (Vault::default(), false),
        },
    };
    let legacy_chain = old.unwrap_or(chain);
    let mut legacy = Vec::new();
    let mut merged = moved;
    for id in known {
        if id == ACCOUNT || !legacy_chain.exists(id)? {
            continue;
        }
        // 总账里已经有了（上次收完没删掉）就不再读它，只删。
        if !vault.tokens.contains_key(id) {
            if let Some(token) = legacy_chain
                .read(id)?
                .map(|f| f.text)
                .filter(|t| !t.is_empty())
            {
                vault.tokens.insert(id.clone(), token);
                merged = true;
            }
        }
        legacy.push(id);
    }
    if merged {
        persist(chain, &vault)?;
    } else if reown {
        // 这次是弹框才读到的：重建成当前程序的，下次启动不再问。失败也不碍事，下次再问一次。
        let _ = persist(chain, &vault);
    }
    for id in legacy {
        let _ = legacy_chain.delete(id);
    }
    if moved {
        if let Some(old) = old {
            let _ = old.delete(ACCOUNT);
        }
    }
    Ok(vault)
}

fn persist(chain: &dyn Keychain, vault: &Vault) -> Result<(), String> {
    if vault.is_empty() {
        return chain.delete(ACCOUNT);
    }
    let text = serde_json::to_string(vault).map_err(|e| e.to_string())?;
    chain.write(ACCOUNT, &text)
}

/// 系统钥匙串里某个 service 下的记录。
pub struct SystemKeychain(&'static str);

#[cfg(target_os = "macos")]
mod mac {
    use std::os::raw::{c_char, c_void};

    use security_framework_sys::base::{errSecItemNotFound, SecKeychainItemRef};
    use security_framework_sys::keychain::{
        SecKeychainAddGenericPassword, SecKeychainFindGenericPassword,
        SecKeychainSetUserInteractionAllowed,
    };
    use security_framework_sys::keychain_item::{
        SecKeychainItemDelete, SecKeychainItemFreeContent,
    };

    use super::{Found, SystemKeychain};
    use crate::remote::FATAL;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// 用户在授权框点了「拒绝」。
    const ERR_USER_CANCELED: i32 = -128;
    /// `errSecAuthFailed`：钥匙串没放行。
    const ERR_AUTH_FAILED: i32 = -25293;
    /// `errSecInteractionNotAllowed`：暗唤醒，系统不出授权框。
    const ERR_INTERACTION: i32 = -25308;

    /// 不是「没有这条」的错误码 → 给人看的话。暗唤醒不带 `[fatal]`，亮屏后再试。
    fn failure(status: i32, what: &str) -> String {
        match status {
            ERR_USER_CANCELED | ERR_AUTH_FAILED => format!("{FATAL}钥匙串没有放行这次{what}"),
            ERR_INTERACTION => "钥匙串这会儿出不了授权框（屏幕还没亮）。亮屏后会再试".into(),
            other => {
                let message = security_framework::base::Error::from_code(other).to_string();
                format!("{FATAL}{what}钥匙串失败（{message}）")
            }
        }
    }

    /// 只拿条目引用（不要密码，不弹框）。没有这条回 `None`。调用方负责 `CFRelease`。
    fn find_item(service: &str, account: &str) -> Result<Option<SecKeychainItemRef>, i32> {
        let mut item: SecKeychainItemRef = std::ptr::null_mut();
        let status = unsafe {
            SecKeychainFindGenericPassword(
                std::ptr::null(),
                service.len() as u32,
                service.as_ptr().cast::<c_char>(),
                account.len() as u32,
                account.as_ptr().cast::<c_char>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut item,
            )
        };
        match status {
            0 if !item.is_null() => Ok(Some(item)),
            0 => Ok(None),
            s if s == errSecItemNotFound => Ok(None),
            s => Err(s),
        }
    }

    /// 读密码字节。`quiet` = 不许系统弹框（要弹的话直接失败）。回原始状态码。
    fn read_raw(service: &str, account: &str, quiet: bool) -> Result<Option<String>, i32> {
        if quiet {
            unsafe { SecKeychainSetUserInteractionAllowed(0) };
        }
        let mut len = 0u32;
        let mut data: *mut c_void = std::ptr::null_mut();
        // 条目引用传空：只要密码字节。
        let status = unsafe {
            SecKeychainFindGenericPassword(
                std::ptr::null(),
                service.len() as u32,
                service.as_ptr().cast::<c_char>(),
                account.len() as u32,
                account.as_ptr().cast::<c_char>(),
                &mut len,
                &mut data,
                std::ptr::null_mut(),
            )
        };
        if quiet {
            unsafe { SecKeychainSetUserInteractionAllowed(1) };
        }
        if status == errSecItemNotFound {
            return Ok(None);
        }
        if status != 0 {
            return Err(status);
        }
        if data.is_null() {
            return Ok(Some(String::new()));
        }
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len as usize) }.to_vec();
        unsafe {
            SecKeychainItemFreeContent(std::ptr::null_mut(), data);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    impl super::Keychain for SystemKeychain {
        fn read(&self, account: &str) -> Result<Option<Found>, String> {
            // 先不许弹框试一次：记录信任当前程序就直接拿到。
            if let Ok(found) = read_raw(self.0, account, true) {
                return Ok(found.map(|text| Found { text, asked: false }));
            }
            match read_raw(self.0, account, false) {
                Ok(found) => Ok(found.map(|text| Found { text, asked: true })),
                Err(status) => Err(failure(status, "读取")),
            }
        }

        fn exists(&self, account: &str) -> Result<bool, String> {
            match find_item(self.0, account) {
                Ok(Some(item)) => {
                    unsafe { CFRelease(item as *const c_void) };
                    Ok(true)
                }
                Ok(None) => Ok(false),
                Err(status) => Err(failure(status, "查找")),
            }
        }

        /// 删掉旧的再新建：新记录归当前程序。原地改不会改归属，别的构建建的记录下次读还要问。
        fn write(&self, account: &str, secret: &str) -> Result<(), String> {
            let service = self.0;
            self.delete(account)?;
            let add = || unsafe {
                SecKeychainAddGenericPassword(
                    std::ptr::null_mut(),
                    service.len() as u32,
                    service.as_ptr().cast::<c_char>(),
                    account.len() as u32,
                    account.as_ptr().cast::<c_char>(),
                    secret.len() as u32,
                    secret.as_ptr().cast::<c_void>(),
                    std::ptr::null_mut(),
                )
            };
            // 刚删掉旧的：建不成就再试一次（内容还在进程缓存里，不会丢）。
            match add() {
                0 => Ok(()),
                _ => match add() {
                    0 => Ok(()),
                    s => Err(failure(s, "写入").replace(FATAL, "")),
                },
            }
        }

        fn delete(&self, account: &str) -> Result<(), String> {
            let Some(item) = find_item(self.0, account).map_err(|s| failure(s, "删除"))? else {
                return Ok(());
            };
            let status = unsafe {
                let status = SecKeychainItemDelete(item);
                CFRelease(item as *const c_void);
                status
            };
            match status {
                0 => Ok(()),
                s if s == errSecItemNotFound => Ok(()),
                s => Err(failure(s, "删除").replace(FATAL, "")),
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl Keychain for SystemKeychain {
    fn read(&self, account: &str) -> Result<Option<Found>, String> {
        match keyring::Entry::new(self.0, account).and_then(|e| e.get_password()) {
            Ok(text) => Ok(Some(Found { text, asked: false })),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("{FATAL}读钥匙串失败（{e}）")),
        }
    }

    fn exists(&self, account: &str) -> Result<bool, String> {
        Ok(self.read(account)?.is_some())
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        keyring::Entry::new(self.0, account)
            .and_then(|e| e.set_password(secret))
            .map_err(|e| format!("存进钥匙串失败：{e}"))
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        match keyring::Entry::new(self.0, account).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("删钥匙串失败：{e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 假钥匙串：记下每个动作；`deny` 里的账户读的时候当用户点了拒绝。
    #[derive(Default)]
    struct Fake {
        items: Mutex<HashMap<String, String>>,
        deny: Mutex<HashSet<String>>,
        /// 当前程序建的（`write` 写出来的）。别的读的时候要弹框。
        owned: Mutex<HashSet<String>>,
        log: Mutex<Vec<String>>,
    }

    impl Fake {
        fn with(items: &[(&str, &str)]) -> Arc<Self> {
            let fake = Self::default();
            for (k, v) in items {
                fake.items
                    .lock()
                    .unwrap()
                    .insert(k.to_string(), v.to_string());
            }
            Arc::new(fake)
        }
        fn reads(&self) -> usize {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter(|l| l.starts_with("read "))
                .count()
        }
        /// 弹了几次授权框。
        fn asks(&self) -> usize {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter(|l| l.starts_with("ask "))
                .count()
        }
        fn item(&self, account: &str) -> Option<String> {
            self.items.lock().unwrap().get(account).cloned()
        }
    }

    impl Keychain for Fake {
        fn read(&self, account: &str) -> Result<Option<Found>, String> {
            self.log.lock().unwrap().push(format!("read {account}"));
            let Some(text) = self.item(account) else {
                return Ok(None);
            };
            if self.owned.lock().unwrap().contains(account) {
                return Ok(Some(Found { text, asked: false }));
            }
            self.log.lock().unwrap().push(format!("ask {account}"));
            if self.deny.lock().unwrap().contains(account) {
                return Err(format!("{FATAL}钥匙串没有放行这次读取"));
            }
            Ok(Some(Found { text, asked: true }))
        }
        fn exists(&self, account: &str) -> Result<bool, String> {
            Ok(self.item(account).is_some())
        }
        fn write(&self, account: &str, secret: &str) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("write {account}"));
            self.owned.lock().unwrap().insert(account.into());
            self.items
                .lock()
                .unwrap()
                .insert(account.into(), secret.into());
            Ok(())
        }
        fn delete(&self, account: &str) -> Result<(), String> {
            self.items.lock().unwrap().remove(account);
            self.owned.lock().unwrap().remove(account);
            Ok(())
        }
    }

    #[test]
    fn renamed_service_is_moved_once() {
        let new = Fake::with(&[]);
        let old = Fake::with(&[(ACCOUNT, r#"{"tokens":{"r1":"a"}}"#), ("r2", "b")]);
        let known = ids(&["r1", "r2"]);
        let secrets = Secrets {
            chain: new.clone(),
            old: Some(old.clone()),
            state: Arc::default(),
        };
        assert_eq!(secrets.token("r1", &known).unwrap().as_deref(), Some("a"));
        assert_eq!(secrets.token("r2", &known).unwrap().as_deref(), Some("b"));
        // 搬进新 service，旧的都删了。
        let stored = parse_vault(&new.item(ACCOUNT).unwrap());
        assert_eq!(stored.tokens.len(), 2);
        assert!(old.item(ACCOUNT).is_none() && old.item("r2").is_none());
        // 下次启动：只读新的，不再问。
        let again = Secrets {
            chain: new.clone(),
            old: Some(old.clone()),
            state: Arc::default(),
        };
        assert_eq!(again.token("r1", &known).unwrap().as_deref(), Some("a"));
        assert_eq!(new.asks(), 0);
    }

    #[test]
    fn one_authorization_per_build() {
        // 总账是别的构建建的：第一次读要授权，读到后归了当前程序。
        let fake = Fake::with(&[(ACCOUNT, r#"{"tokens":{"r1":"a","r2":"b"}}"#)]);
        let known = ids(&["r1", "r2"]);
        let first = Secrets::new(fake.clone());
        assert_eq!(first.token("r1", &known).unwrap().as_deref(), Some("a"));
        assert_eq!(first.token("r2", &known).unwrap().as_deref(), Some("b"));
        assert_eq!(fake.asks(), 1);
        // 同一个构建再启动：不再问，内容没变。
        let again = Secrets::new(fake.clone());
        assert_eq!(again.token("r2", &known).unwrap().as_deref(), Some("b"));
        assert_eq!(fake.asks(), 1);
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn vault_reads_nested_and_flat_forms() {
        let v = parse_vault(r#"{"tokens":{"r1":"dock_a","r2":""},"passwords":{"r1":"pw"}}"#);
        assert_eq!(v.tokens.get("r1").map(String::as_str), Some("dock_a"));
        assert!(!v.tokens.contains_key("r2"));
        assert_eq!(v.passwords.get("r1").map(String::as_str), Some("pw"));
        // 上一版的平铺写法。
        let flat = parse_vault(r#"{"r1":"dock_a","r2":"dock_b","empty":""}"#);
        assert_eq!(flat.tokens.len(), 2);
        assert!(parse_vault("not-json").is_empty());
    }

    #[test]
    fn every_connection_shares_one_read() {
        let fake = Fake::with(&[(ACCOUNT, r#"{"tokens":{"r1":"a","r2":"b"}}"#)]);
        let secrets = Secrets::new(fake.clone());
        let known = ids(&["r1", "r2"]);
        assert_eq!(secrets.token("r1", &known).unwrap().as_deref(), Some("a"));
        assert_eq!(secrets.token("r2", &known).unwrap().as_deref(), Some("b"));
        assert_eq!(fake.reads(), 1);
    }

    #[test]
    fn denied_read_is_not_asked_again_until_retry() {
        let fake = Fake::with(&[(ACCOUNT, r#"{"tokens":{"r1":"a"}}"#)]);
        fake.deny.lock().unwrap().insert(ACCOUNT.into());
        let secrets = Secrets::new(fake.clone());
        let known = ids(&["r1", "r2", "r3"]);
        // 启动时三条连接都来要：只弹一次框。
        for id in ["r1", "r2", "r3"] {
            assert!(secrets.token(id, &known).unwrap_err().starts_with(FATAL));
        }
        assert_eq!(fake.reads(), 1);
        // 用户主动重连：再问一次。
        fake.deny.lock().unwrap().clear();
        secrets.retry();
        assert_eq!(secrets.token("r1", &known).unwrap().as_deref(), Some("a"));
        assert_eq!(fake.reads(), 2);
    }

    #[test]
    fn writing_never_reads_the_password_again() {
        let fake = Fake::with(&[(ACCOUNT, r#"{"tokens":{"r1":"a"}}"#)]);
        let secrets = Secrets::new(fake.clone());
        let known = ids(&["r1", "r2"]);
        secrets.token("r1", &known).unwrap();
        secrets
            .update(&known, |v| {
                v.tokens.insert("r2".into(), "b".into());
                v.passwords.insert("r2".into(), "pw".into());
            })
            .unwrap();
        secrets.forget("r1", &known);
        assert_eq!(fake.reads(), 1);
        let stored = parse_vault(&fake.item(ACCOUNT).unwrap());
        assert_eq!(stored.tokens.get("r2").map(String::as_str), Some("b"));
        assert_eq!(stored.passwords.get("r2").map(String::as_str), Some("pw"));
        assert!(!stored.tokens.contains_key("r1"));
    }

    #[test]
    fn interrupted_migration_leaves_nothing_half_done() {
        let fake = Fake::with(&[("r1", "a"), ("r2", "b"), ("r3", "c")]);
        fake.deny.lock().unwrap().insert("r3".into());
        let secrets = Secrets::new(fake.clone());
        let known = ids(&["r1", "r2", "r3"]);
        assert!(secrets.token("r1", &known).is_err());
        // 没写总账、旧记录一条没删。
        assert!(fake.item(ACCOUNT).is_none());
        assert_eq!(fake.item("r1").as_deref(), Some("a"));
        // 再来一次（这次放行）：三条都进总账，旧记录全删。
        fake.deny.lock().unwrap().clear();
        secrets.retry();
        assert_eq!(secrets.token("r3", &known).unwrap().as_deref(), Some("c"));
        let stored = parse_vault(&fake.item(ACCOUNT).unwrap());
        assert_eq!(stored.tokens.len(), 3);
        for id in ["r1", "r2", "r3"] {
            assert!(fake.item(id).is_none(), "{id} 的旧记录还在");
        }
    }

    #[test]
    fn leftover_legacy_item_is_deleted_without_reading_it() {
        // 上一版收进总账后没删掉的旧记录。
        let fake = Fake::with(&[(ACCOUNT, r#"{"r1":"a"}"#), ("r1", "a")]);
        let secrets = Secrets::new(fake.clone());
        secrets.token("r1", &ids(&["r1"])).unwrap();
        assert_eq!(fake.reads(), 1);
        assert!(fake.item("r1").is_none());
    }

    #[test]
    fn forgetting_while_denied_applies_after_next_read() {
        let fake = Fake::with(&[(ACCOUNT, r#"{"tokens":{"r1":"a","r2":"b"}}"#)]);
        fake.deny.lock().unwrap().insert(ACCOUNT.into());
        let secrets = Secrets::new(fake.clone());
        secrets.forget("r1", &ids(&["r1", "r2"]));
        fake.deny.lock().unwrap().clear();
        secrets.retry();
        assert_eq!(secrets.token("r1", &ids(&["r2"])).unwrap(), None);
        let stored = parse_vault(&fake.item(ACCOUNT).unwrap());
        assert!(!stored.tokens.contains_key("r1"));
        assert_eq!(stored.tokens.get("r2").map(String::as_str), Some("b"));
    }
}
