//! 程序坞图标跟随白天 / 黑夜（浅色模式白底黑标、深色模式黑底白标）。
//!
//! - macOS 自己的规则是看「外观 → 图标和小组件样式」：样式是「默认」时深色模式下也是浅色图标
//!   （2026-12-05 本机实测）。用户要的是跟白天黑夜走，所以 App 开着时由进程自己按
//!   浅色 / 深色模式设程序坞图标：启动时设一次，之后每 2 秒看一眼系统设置，变了再换。
//!   开发版、打包版都这样。App 没开着时程序坞 / 访达里的图标由系统按包里的 Assets.car 定。
//! - 两张图是 Icon Composer 按同一份 icons/Dock.icon 渲染的（ictool --rendition Default / Dark）。

use std::os::raw::{c_char, c_void};
use std::time::Duration;

use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::NSData;

const LIGHT: &[u8] = include_bytes!("../icons/dev-light.png");
const DARK: &[u8] = include_bytes!("../icons/dev-dark.png");

/// 按浅色 / 深色模式设程序坞图标，并在后台跟着系统切换。
pub fn follow_system(app: &tauri::AppHandle) {
    let mut dark = interface_dark();
    apply(dark);
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        let now = interface_dark();
        if now != dark {
            dark = now;
            let _ = app.run_on_main_thread(move || apply(now));
        }
    });
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFPreferencesAnyApplication: *const c_void;
    fn CFPreferencesAppSynchronize(app: *const c_void) -> u8;
    fn CFPreferencesCopyAppValue(key: *const c_void, app: *const c_void) -> *const c_void;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        s: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetCString(s: *const c_void, buf: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(cf: *const c_void);
}

/// 浅色 / 深色模式（`AppleInterfaceStyle` = `Dark`；「自动」模式切换时系统也改它）。
fn interface_dark() -> bool {
    global_string(c"AppleInterfaceStyle").is_some_and(|v| v == "Dark")
}

/// 读全局偏好里的一个字符串。每次先同步，拿到系统设置刚写的值。
fn global_string(key: &std::ffi::CStr) -> Option<String> {
    const UTF8: u32 = 0x0800_0100;
    unsafe {
        let key = CFStringCreateWithCString(std::ptr::null(), key.as_ptr(), UTF8);
        CFPreferencesAppSynchronize(kCFPreferencesAnyApplication);
        let value = CFPreferencesCopyAppValue(key, kCFPreferencesAnyApplication);
        CFRelease(key);
        if value.is_null() {
            return None;
        }
        let mut buf = [0 as c_char; 128];
        let ok = CFGetTypeID(value) == CFStringGetTypeID()
            && CFStringGetCString(value, buf.as_mut_ptr(), buf.len() as isize, UTF8) != 0;
        CFRelease(value);
        ok.then(|| {
            std::ffi::CStr::from_ptr(buf.as_ptr())
                .to_string_lossy()
                .into_owned()
        })
    }
}

/// 换程序坞图标。要在主线程调。
fn apply(dark: bool) {
    let data = NSData::with_bytes(if dark { DARK } else { LIGHT });
    unsafe {
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithData: &*data];
        if image.is_null() {
            return;
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setApplicationIconImage: image];
        let _: () = msg_send![image, release];
    }
}

#[cfg(test)]
mod tests {
    fn defaults(key: &str) -> Option<String> {
        let out = std::process::Command::new("defaults")
            .args(["read", "-g", key])
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// 读到的和 `defaults read -g` 一致（没设这个键 = None）。
    #[test]
    fn reads_the_same_preferences_as_defaults() {
        assert_eq!(
            super::global_string(c"AppleInterfaceStyle"),
            defaults("AppleInterfaceStyle")
        );
        // 只认字符串：布尔值的键回 None，不会被当成「深色」。
        assert_eq!(
            super::global_string(c"AppleInterfaceStyleSwitchesAutomatically"),
            None
        );
    }

    #[test]
    fn both_renders_are_png() {
        assert!(super::LIGHT.starts_with(b"\x89PNG"));
        assert!(super::DARK.starts_with(b"\x89PNG"));
    }
}
