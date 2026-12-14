//! 国产 Linux 桌面原生窗口与文件对话框适配层（运行时 dlopen，零编译期 GUI 依赖）
//!
//! 设计目标：
//! - 同一份二进制文件在编译期 **不链接** `libgtk-3` / `libwebkit2gtk`，
//!   启动时按优先级动态加载：
//!   1. `libwebkit2gtk-4.1.so.0`（银河麒麟 V11 / OpenKylin 2.0 / Deepin 23 / Ubuntu 22–24 / Debian 12）
//!   2. `libwebkit2gtk-4.0.so.37`（统信 UOS V20 1043–1070 / 银河麒麟 V10 & V10 SP1 / Debian 10）
//! - 同时复用系统预装的 `libgtk-3.so.0` 实现进程内原生文件/目录/保存对话框（`GtkFileChooserDialog`），
//!   即使系统未安装 `zenity` / `kdialog`（如银河麒麟 V10 SP1 默认镜像），也能弹出原生对话框并返回真实磁盘路径。
//! - 若系统完全缺少 WebKit2GTK 或处于无图形界面环境，调用方可无缝回退到桌面浏览器模式或无头服务模式。

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use libloading::Library;

use crate::linux_print::DialogFilter;

// GTK3 常量
const GTK_WINDOW_TOPLEVEL: c_int = 0;
const GTK_WIN_POS_CENTER: c_int = 1;
const GTK_FILE_CHOOSER_ACTION_OPEN: c_int = 0;
const GTK_FILE_CHOOSER_ACTION_SAVE: c_int = 1;
const GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER: c_int = 2;
const GTK_RESPONSE_ACCEPT: c_int = -3;
const GTK_RESPONSE_OK: c_int = -5;
const GTK_RESPONSE_CANCEL: c_int = -6;

// WebKitPolicyDecisionType 常量
const WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION: c_int = 0;
const WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION: c_int = 1;

#[repr(C)]
struct GSList {
    data: *mut c_void,
    next: *mut GSList,
}

type GSourceFunc = unsafe extern "C" fn(*mut c_void) -> c_int;

#[derive(Debug, Clone)]
pub struct WebViewProbeInfo {
    pub webkit_soname: &'static str,
    pub webkit_version: Option<(u32, u32, u32)>,
    pub has_display: bool,
}

struct GuiApi {
    // 保持动态库句柄生命周期至进程退出，避免 dlclose 卸载 GTK/WebKit 全局状态引发崩溃
    _glib: Library,
    _gobject: Library,
    _gtk: Library,
    _webkit: Library,

    webkit_soname: &'static str,
    webkit_version: Option<(u32, u32, u32)>,

    // GLib
    g_free: unsafe extern "C" fn(*mut c_void),
    g_idle_add: unsafe extern "C" fn(GSourceFunc, *mut c_void) -> c_uint,
    g_slist_free: unsafe extern "C" fn(*mut GSList),
    g_set_prgname: Option<unsafe extern "C" fn(*const c_char)>,

    // GObject
    g_signal_connect_data: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_void,
        *mut c_void,
        *const c_void,
        c_uint,
    ) -> usize,

    // GTK3 Window & Main Loop
    gtk_init_check: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) -> c_int,
    gtk_main: unsafe extern "C" fn(),
    gtk_main_quit: unsafe extern "C" fn(),
    gtk_window_new: unsafe extern "C" fn(c_int) -> *mut c_void,
    gtk_window_set_title: unsafe extern "C" fn(*mut c_void, *const c_char),
    gtk_window_set_default_size: unsafe extern "C" fn(*mut c_void, c_int, c_int),
    gtk_window_set_position: unsafe extern "C" fn(*mut c_void, c_int),
    gtk_window_set_icon_from_file:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void) -> c_int>,
    gtk_window_set_modal: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    gtk_container_add: unsafe extern "C" fn(*mut c_void, *mut c_void),
    gtk_widget_show_all: unsafe extern "C" fn(*mut c_void),
    gtk_widget_destroy: unsafe extern "C" fn(*mut c_void),
    gtk_widget_grab_focus: Option<unsafe extern "C" fn(*mut c_void)>,

    // GTK3 FileChooserDialog（不传变参项，按钮统一用非变参 gtk_dialog_add_button 添加，确保 ARM64/x64 ABI 安全）
    gtk_file_chooser_dialog_new: Option<
        unsafe extern "C" fn(*const c_char, *mut c_void, c_int, *const c_char, ...) -> *mut c_void,
    >,
    gtk_dialog_add_button:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> *mut c_void>,
    gtk_dialog_set_default_response: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    gtk_dialog_run: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    gtk_file_chooser_set_select_multiple: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    gtk_file_chooser_set_do_overwrite_confirmation:
        Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    gtk_file_chooser_set_current_folder:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int>,
    gtk_file_chooser_set_current_name: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    gtk_file_chooser_get_filename: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_char>,
    gtk_file_chooser_get_filenames: Option<unsafe extern "C" fn(*mut c_void) -> *mut GSList>,
    gtk_file_filter_new: Option<unsafe extern "C" fn() -> *mut c_void>,
    gtk_file_filter_set_name: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    gtk_file_filter_add_pattern: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    gtk_file_chooser_add_filter: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,

    // WebKit2GTK (4.0 & 4.1 公共 C ABI)
    webkit_website_data_manager_new:
        Option<unsafe extern "C" fn(*const c_char, ...) -> *mut c_void>,
    webkit_web_context_new_with_website_data_manager:
        Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    webkit_web_view_new_with_context: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    webkit_web_view_new: unsafe extern "C" fn() -> *mut c_void,
    webkit_web_view_load_uri: unsafe extern "C" fn(*mut c_void, *const c_char),
    webkit_web_view_get_settings: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    webkit_settings_set_enable_javascript: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    webkit_settings_set_enable_html5_local_storage:
        Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    webkit_settings_set_enable_html5_database: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    webkit_settings_set_javascript_can_access_clipboard:
        Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    webkit_settings_set_enable_developer_extras: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    webkit_settings_set_enable_smooth_scrolling: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    webkit_navigation_policy_decision_get_navigation_action:
        Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    webkit_navigation_policy_decision_get_request:
        Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    webkit_navigation_action_get_request: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    webkit_uri_request_get_uri: Option<unsafe extern "C" fn(*mut c_void) -> *const c_char>,
    webkit_policy_decision_ignore: Option<unsafe extern "C" fn(*mut c_void)>,
}

static GUI_API: OnceLock<Result<GuiApi, String>> = OnceLock::new();
static GTK_WINDOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static MAIN_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

unsafe fn load_sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    lib.get::<T>(name)
        .map(|s| *s)
        .map_err(|e| {
            format!(
                "缺少符号 {}: {}",
                String::from_utf8_lossy(name).trim_end_matches('\0'),
                e
            )
        })
}

unsafe fn load_opt_sym<T: Copy>(lib: &Library, name: &[u8]) -> Option<T> {
    lib.get::<T>(name).ok().map(|s| *s)
}

fn load_gui_api() -> Result<&'static GuiApi, String> {
    let res = GUI_API.get_or_init(|| unsafe {
        let glib = Library::new("libglib-2.0.so.0")
            .or_else(|_| Library::new("libglib-2.0.so"))
            .map_err(|e| format!("未找到 libglib-2.0.so.0: {}", e))?;
        let gobject = Library::new("libgobject-2.0.so.0")
            .or_else(|_| Library::new("libgobject-2.0.so"))
            .map_err(|e| format!("未找到 libgobject-2.0.so.0: {}", e))?;
        let gtk = Library::new("libgtk-3.so.0")
            .or_else(|_| Library::new("libgtk-3.so"))
            .map_err(|e| format!("未找到 libgtk-3.so.0: {}", e))?;

        let webkit_candidates: [&'static str; 3] = [
            "libwebkit2gtk-4.1.so.0",
            "libwebkit2gtk-4.0.so.37",
            "libwebkit2gtk-4.0.so",
        ];
        let mut loaded_webkit: Option<(Library, &'static str)> = None;
        let mut last_err = String::new();
        for soname in &webkit_candidates {
            match Library::new(soname) {
                Ok(lib) => {
                    loaded_webkit = Some((lib, *soname));
                    break;
                }
                Err(e) => {
                    last_err = format!("{}: {}", soname, e);
                }
            }
        }
        let (webkit, webkit_soname) = loaded_webkit.ok_or_else(|| {
            format!(
                "未找到系统 WebKit2GTK (已尝试 4.1 与 4.0，最后错误: {})",
                last_err
            )
        })?;

        let major_fn: Option<unsafe extern "C" fn() -> c_uint> =
            load_opt_sym(&webkit, b"webkit_get_major_version\0");
        let minor_fn: Option<unsafe extern "C" fn() -> c_uint> =
            load_opt_sym(&webkit, b"webkit_get_minor_version\0");
        let micro_fn: Option<unsafe extern "C" fn() -> c_uint> =
            load_opt_sym(&webkit, b"webkit_get_micro_version\0");
        let webkit_version = match (major_fn, minor_fn, micro_fn) {
            (Some(maj), Some(min), Some(mic)) => Some((maj(), min(), mic())),
            _ => None,
        };

        let api = GuiApi {
            g_free: load_sym(&glib, b"g_free\0")?,
            g_idle_add: load_sym(&glib, b"g_idle_add\0")?,
            g_slist_free: load_sym(&glib, b"g_slist_free\0")?,
            g_set_prgname: load_opt_sym(&glib, b"g_set_prgname\0"),

            g_signal_connect_data: load_sym(&gobject, b"g_signal_connect_data\0")?,

            gtk_init_check: load_sym(&gtk, b"gtk_init_check\0")?,
            gtk_main: load_sym(&gtk, b"gtk_main\0")?,
            gtk_main_quit: load_sym(&gtk, b"gtk_main_quit\0")?,
            gtk_window_new: load_sym(&gtk, b"gtk_window_new\0")?,
            gtk_window_set_title: load_sym(&gtk, b"gtk_window_set_title\0")?,
            gtk_window_set_default_size: load_sym(&gtk, b"gtk_window_set_default_size\0")?,
            gtk_window_set_position: load_sym(&gtk, b"gtk_window_set_position\0")?,
            gtk_window_set_icon_from_file: load_opt_sym(&gtk, b"gtk_window_set_icon_from_file\0"),
            gtk_window_set_modal: load_opt_sym(&gtk, b"gtk_window_set_modal\0"),
            gtk_container_add: load_sym(&gtk, b"gtk_container_add\0")?,
            gtk_widget_show_all: load_sym(&gtk, b"gtk_widget_show_all\0")?,
            gtk_widget_destroy: load_sym(&gtk, b"gtk_widget_destroy\0")?,
            gtk_widget_grab_focus: load_opt_sym(&gtk, b"gtk_widget_grab_focus\0"),

            gtk_file_chooser_dialog_new: load_opt_sym(&gtk, b"gtk_file_chooser_dialog_new\0"),
            gtk_dialog_add_button: load_opt_sym(&gtk, b"gtk_dialog_add_button\0"),
            gtk_dialog_set_default_response: load_opt_sym(
                &gtk,
                b"gtk_dialog_set_default_response\0",
            ),
            gtk_dialog_run: load_opt_sym(&gtk, b"gtk_dialog_run\0"),
            gtk_file_chooser_set_select_multiple: load_opt_sym(
                &gtk,
                b"gtk_file_chooser_set_select_multiple\0",
            ),
            gtk_file_chooser_set_do_overwrite_confirmation: load_opt_sym(
                &gtk,
                b"gtk_file_chooser_set_do_overwrite_confirmation\0",
            ),
            gtk_file_chooser_set_current_folder: load_opt_sym(
                &gtk,
                b"gtk_file_chooser_set_current_folder\0",
            ),
            gtk_file_chooser_set_current_name: load_opt_sym(
                &gtk,
                b"gtk_file_chooser_set_current_name\0",
            ),
            gtk_file_chooser_get_filename: load_opt_sym(&gtk, b"gtk_file_chooser_get_filename\0"),
            gtk_file_chooser_get_filenames: load_opt_sym(&gtk, b"gtk_file_chooser_get_filenames\0"),
            gtk_file_filter_new: load_opt_sym(&gtk, b"gtk_file_filter_new\0"),
            gtk_file_filter_set_name: load_opt_sym(&gtk, b"gtk_file_filter_set_name\0"),
            gtk_file_filter_add_pattern: load_opt_sym(&gtk, b"gtk_file_filter_add_pattern\0"),
            gtk_file_chooser_add_filter: load_opt_sym(&gtk, b"gtk_file_chooser_add_filter\0"),

            webkit_website_data_manager_new: load_opt_sym(
                &webkit,
                b"webkit_website_data_manager_new\0",
            ),
            webkit_web_context_new_with_website_data_manager: load_opt_sym(
                &webkit,
                b"webkit_web_context_new_with_website_data_manager\0",
            ),
            webkit_web_view_new_with_context: load_opt_sym(
                &webkit,
                b"webkit_web_view_new_with_context\0",
            ),
            webkit_web_view_new: load_sym(&webkit, b"webkit_web_view_new\0")?,
            webkit_web_view_load_uri: load_sym(&webkit, b"webkit_web_view_load_uri\0")?,
            webkit_web_view_get_settings: load_opt_sym(&webkit, b"webkit_web_view_get_settings\0"),
            webkit_settings_set_enable_javascript: load_opt_sym(
                &webkit,
                b"webkit_settings_set_enable_javascript\0",
            ),
            webkit_settings_set_enable_html5_local_storage: load_opt_sym(
                &webkit,
                b"webkit_settings_set_enable_html5_local_storage\0",
            ),
            webkit_settings_set_enable_html5_database: load_opt_sym(
                &webkit,
                b"webkit_settings_set_enable_html5_database\0",
            ),
            webkit_settings_set_javascript_can_access_clipboard: load_opt_sym(
                &webkit,
                b"webkit_settings_set_javascript_can_access_clipboard\0",
            ),
            webkit_settings_set_enable_developer_extras: load_opt_sym(
                &webkit,
                b"webkit_settings_set_enable_developer_extras\0",
            ),
            webkit_settings_set_enable_smooth_scrolling: load_opt_sym(
                &webkit,
                b"webkit_settings_set_enable_smooth_scrolling\0",
            ),
            webkit_navigation_policy_decision_get_navigation_action: load_opt_sym(
                &webkit,
                b"webkit_navigation_policy_decision_get_navigation_action\0",
            ),
            webkit_navigation_policy_decision_get_request: load_opt_sym(
                &webkit,
                b"webkit_navigation_policy_decision_get_request\0",
            ),
            webkit_navigation_action_get_request: load_opt_sym(
                &webkit,
                b"webkit_navigation_action_get_request\0",
            ),
            webkit_uri_request_get_uri: load_opt_sym(&webkit, b"webkit_uri_request_get_uri\0"),
            webkit_policy_decision_ignore: load_opt_sym(&webkit, b"webkit_policy_decision_ignore\0"),

            webkit_soname,
            webkit_version,
            _glib: glib,
            _gobject: gobject,
            _gtk: gtk,
            _webkit: webkit,
        };
        Ok(api)
    });

    match res {
        Ok(api) => Ok(api),
        Err(e) => Err(e.clone()),
    }
}

fn has_gui_display() -> bool {
    let has_x11 = std::env::var_os("DISPLAY").map_or(false, |v| !v.is_empty());
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").map_or(false, |v| !v.is_empty());
    has_x11 || has_wayland
}

/// 探测系统 GTK3 + WebKit2GTK（仅 dlopen 与读版本号，不触碰 X11，可安全用于 --self-check）
pub fn probe_native_webview() -> Result<WebViewProbeInfo, String> {
    let api = load_gui_api()?;
    Ok(WebViewProbeInfo {
        webkit_soname: api.webkit_soname,
        webkit_version: api.webkit_version,
        has_display: has_gui_display(),
    })
}

/// 当前是否正运行在原生 GTK3 桌面窗口模式中
pub fn is_gtk_window_active() -> bool {
    GTK_WINDOW_ACTIVE.load(Ordering::SeqCst)
}

unsafe extern "C" fn on_window_destroy(_widget: *mut c_void, _user_data: *mut c_void) {
    GTK_WINDOW_ACTIVE.store(false, Ordering::SeqCst);
    MAIN_WINDOW.store(ptr::null_mut(), Ordering::SeqCst);
    if let Ok(api) = load_gui_api() {
        (api.gtk_main_quit)();
    }
}

/// 拦截外部 http(s) 链接与意外的 file:// 跳转：
/// - 本地 `127.0.0.1` / `localhost` / `about:` / `blob:` / `data:` 正常放行
/// - 外部网页改由系统默认浏览器 (`xdg-open`) 打开，不离开应用界面
/// - `file://` 直接忽略，防止用户误拖非支持文件导致整个窗口跳转离开应用
unsafe extern "C" fn on_decide_policy(
    _webview: *mut c_void,
    decision: *mut c_void,
    decision_type: c_int,
    _user_data: *mut c_void,
) -> c_int {
    if decision_type != WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION
        && decision_type != WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION
    {
        return 0; // FALSE: 使用 WebKit 默认策略
    }

    let api = match load_gui_api() {
        Ok(a) => a,
        Err(_) => return 0,
    };

    let req = if let (Some(get_action), Some(get_req)) = (
        api.webkit_navigation_policy_decision_get_navigation_action,
        api.webkit_navigation_action_get_request,
    ) {
        let action = get_action(decision);
        if action.is_null() {
            ptr::null_mut()
        } else {
            get_req(action)
        }
    } else if let Some(get_req) = api.webkit_navigation_policy_decision_get_request {
        get_req(decision)
    } else {
        ptr::null_mut()
    };

    if req.is_null() {
        return 0;
    }

    let uri_ptr = match api.webkit_uri_request_get_uri {
        Some(f) => f(req),
        None => return 0,
    };
    if uri_ptr.is_null() {
        return 0;
    }

    let uri = CStr::from_ptr(uri_ptr).to_string_lossy();
    let is_local = uri.starts_with("http://127.0.0.1")
        || uri.starts_with("http://localhost")
        || uri.starts_with("about:")
        || uri.starts_with("blob:")
        || uri.starts_with("data:");

    if is_local {
        return 0;
    }

    if let Some(ignore_fn) = api.webkit_policy_decision_ignore {
        ignore_fn(decision);
    }

    if uri.starts_with("http://") || uri.starts_with("https://") {
        let _ = crate::linux_print::open_with_system(&uri);
    }
    1 // TRUE: 已处理
}

/// 拦截 `window.open` / `target="_blank"`：外部链接交给系统浏览器，不创建空白子窗口
unsafe extern "C" fn on_create_webview(
    _webview: *mut c_void,
    nav_action: *mut c_void,
    _user_data: *mut c_void,
) -> *mut c_void {
    if let Ok(api) = load_gui_api() {
        if let (Some(get_req), Some(get_uri)) = (
            api.webkit_navigation_action_get_request,
            api.webkit_uri_request_get_uri,
        ) {
            if !nav_action.is_null() {
                let req = get_req(nav_action);
                if !req.is_null() {
                    let uri_ptr = get_uri(req);
                    if !uri_ptr.is_null() {
                        let uri = CStr::from_ptr(uri_ptr).to_string_lossy();
                        if uri.starts_with("http://") || uri.starts_with("https://") {
                            let _ = crate::linux_print::open_with_system(&uri);
                        }
                    }
                }
            }
        }
    }
    ptr::null_mut()
}

/// 在当前线程（必须为主线程）启动原生 GTK3 + WebKit2GTK 独立桌面窗口并进入事件循环。
/// 窗口关闭后返回 `Ok(())`；若无图形环境或缺少 WebKit2GTK，返回 `Err(...)` 供调用方回退浏览器模式。
pub fn run_native_window(
    url: &str,
    title: &str,
    icon_path: Option<&Path>,
) -> Result<(), String> {
    if !has_gui_display() {
        return Err("未检测到桌面图形环境 (DISPLAY / WAYLAND_DISPLAY 未设置)".to_string());
    }

    // 国产显卡（飞腾 X100 / 景嘉微 / 摩尔线程 / 虚拟机 / UOS 老显卡驱动）下，
    // WebKit2GTK 硬件合成与 DMABUF 渲染器极易白屏或黑屏，默认关闭以保证稳定显示。
    // 若用户显式配置了环境变量则尊重用户设置。
    if std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none() {
        std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
    }
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    let api = load_gui_api()?;

    unsafe {
        if let Some(set_prg) = api.g_set_prgname {
            if let Ok(c_prg) = CString::new("ticketchan") {
                set_prg(c_prg.as_ptr());
            }
        }

        if (api.gtk_init_check)(ptr::null_mut(), ptr::null_mut()) == 0 {
            return Err("GTK3 初始化失败（无法连接到 X11/Wayland 显示服务）".to_string());
        }

        let window = (api.gtk_window_new)(GTK_WINDOW_TOPLEVEL);
        if window.is_null() {
            return Err("创建 GTK3 主窗口失败".to_string());
        }

        if let Ok(c_title) = CString::new(title) {
            (api.gtk_window_set_title)(window, c_title.as_ptr());
        }
        (api.gtk_window_set_default_size)(window, 1280, 800);
        (api.gtk_window_set_position)(window, GTK_WIN_POS_CENTER);

        if let (Some(set_icon), Some(icon)) = (api.gtk_window_set_icon_from_file, icon_path) {
            if icon.exists() {
                if let Ok(c_icon) = CString::new(icon.to_string_lossy().as_bytes()) {
                    let _ = set_icon(window, c_icon.as_ptr(), ptr::null_mut());
                }
            }
        }

        // 创建带持久化数据目录的 WebKitWebView（保留 localStorage 偏好设置与快捷键布局）
        let webview = create_persistent_webview(api);
        if webview.is_null() {
            (api.gtk_widget_destroy)(window);
            return Err("创建 WebKitWebView 失败".to_string());
        }

        // 配置 WebKitSettings（兼容 WebKitGTK 2.24 ~ 2.46）
        if let Some(get_settings) = api.webkit_web_view_get_settings {
            let settings = get_settings(webview);
            if !settings.is_null() {
                if let Some(f) = api.webkit_settings_set_enable_javascript {
                    f(settings, 1);
                }
                if let Some(f) = api.webkit_settings_set_enable_html5_local_storage {
                    f(settings, 1);
                }
                if let Some(f) = api.webkit_settings_set_enable_html5_database {
                    f(settings, 1);
                }
                if let Some(f) = api.webkit_settings_set_javascript_can_access_clipboard {
                    f(settings, 1);
                }
                if let Some(f) = api.webkit_settings_set_enable_smooth_scrolling {
                    f(settings, 1);
                }
                if std::env::var("TICKETCHAN_DEVTOOLS").as_deref() == Ok("1") {
                    if let Some(f) = api.webkit_settings_set_enable_developer_extras {
                        f(settings, 1);
                    }
                }
            }
        }

        // 绑定窗口销毁、导航策略与弹窗拦截信号
        if let Ok(sig) = CString::new("destroy") {
            (api.g_signal_connect_data)(
                window,
                sig.as_ptr(),
                on_window_destroy as *const c_void,
                ptr::null_mut(),
                ptr::null(),
                0,
            );
        }
        if let Ok(sig) = CString::new("decide-policy") {
            (api.g_signal_connect_data)(
                webview,
                sig.as_ptr(),
                on_decide_policy as *const c_void,
                ptr::null_mut(),
                ptr::null(),
                0,
            );
        }
        if let Ok(sig) = CString::new("create") {
            (api.g_signal_connect_data)(
                webview,
                sig.as_ptr(),
                on_create_webview as *const c_void,
                ptr::null_mut(),
                ptr::null(),
                0,
            );
        }

        (api.gtk_container_add)(window, webview);

        let c_url = CString::new(url).map_err(|e| format!("URL 编码失败: {}", e))?;
        (api.webkit_web_view_load_uri)(webview, c_url.as_ptr());

        (api.gtk_widget_show_all)(window);
        if let Some(focus) = api.gtk_widget_grab_focus {
            focus(webview);
        }

        MAIN_WINDOW.store(window, Ordering::SeqCst);
        GTK_WINDOW_ACTIVE.store(true, Ordering::SeqCst);

        let ver_str = match api.webkit_version {
            Some((maj, min, mic)) => format!("{}.{}.{}", maj, min, mic),
            None => "unknown".to_string(),
        };
        println!(
            "已启动原生桌面窗口: {} (WebKitGTK {})",
            api.webkit_soname, ver_str
        );

        // 进入 GTK3 主事件循环，直到用户关闭窗口或外部触发退出
        (api.gtk_main)();

        GTK_WINDOW_ACTIVE.store(false, Ordering::SeqCst);
        MAIN_WINDOW.store(ptr::null_mut(), Ordering::SeqCst);
    }

    Ok(())
}

unsafe fn create_persistent_webview(api: &GuiApi) -> *mut c_void {
    if let (Some(new_mgr), Some(new_ctx), Some(new_wv)) = (
        api.webkit_website_data_manager_new,
        api.webkit_web_context_new_with_website_data_manager,
        api.webkit_web_view_new_with_context,
    ) {
        let base_dir = dirs::data_local_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir)
            .join("ticketchan")
            .join("webkit");
        let data_dir = base_dir.join("data");
        let cache_dir = base_dir.join("cache");
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&cache_dir);

        if let (Ok(k_data), Ok(v_data), Ok(k_cache), Ok(v_cache)) = (
            CString::new("base-data-directory"),
            CString::new(data_dir.to_string_lossy().as_bytes()),
            CString::new("base-cache-directory"),
            CString::new(cache_dir.to_string_lossy().as_bytes()),
        ) {
            let mgr = new_mgr(
                k_data.as_ptr(),
                v_data.as_ptr(),
                k_cache.as_ptr(),
                v_cache.as_ptr(),
                ptr::null::<c_char>(),
            );
            if !mgr.is_null() {
                let ctx = new_ctx(mgr);
                if !ctx.is_null() {
                    let wv = new_wv(ctx);
                    if !wv.is_null() {
                        return wv;
                    }
                }
            }
        }
    }

    // 回退默认上下文
    (api.webkit_web_view_new)()
}

unsafe extern "C" fn idle_quit_cb(_data: *mut c_void) -> c_int {
    if let Ok(api) = load_gui_api() {
        let win = MAIN_WINDOW.swap(ptr::null_mut(), Ordering::SeqCst);
        GTK_WINDOW_ACTIVE.store(false, Ordering::SeqCst);
        if !win.is_null() {
            (api.gtk_widget_destroy)(win);
        } else {
            (api.gtk_main_quit)();
        }
    }
    0 // G_SOURCE_REMOVE
}

/// 跨线程通知原生 GTK3 窗口退出（例如收到 Ctrl+C 或 /api/shutdown）
pub fn request_quit() {
    if !GTK_WINDOW_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    if let Ok(api) = load_gui_api() {
        unsafe {
            (api.g_idle_add)(idle_quit_cb, ptr::null_mut());
        }
    }
}

// =============================================================================
// 进程内原生 GTK3 文件 / 目录 / 保存对话框（跨线程经 g_idle_add 派发到 GTK 主线程）
// =============================================================================

struct OpenDialogReq {
    title: String,
    multiple: bool,
    directory: bool,
    filters: Vec<DialogFilter>,
    tx: mpsc::SyncSender<Result<Option<Vec<String>>, String>>,
}

struct SaveDialogReq {
    title: String,
    default_path: Option<String>,
    filters: Vec<DialogFilter>,
    tx: mpsc::SyncSender<Result<Option<String>, String>>,
}

unsafe fn attach_filters(api: &GuiApi, dialog: *mut c_void, filters: &[DialogFilter]) {
    let (Some(new_f), Some(set_name), Some(add_pat), Some(add_f)) = (
        api.gtk_file_filter_new,
        api.gtk_file_filter_set_name,
        api.gtk_file_filter_add_pattern,
        api.gtk_file_chooser_add_filter,
    ) else {
        return;
    };

    for f in filters {
        if f.extensions.is_empty() {
            continue;
        }
        let gf = new_f();
        if gf.is_null() {
            continue;
        }
        if let Ok(cname) = CString::new(f.name.as_str()) {
            set_name(gf, cname.as_ptr());
        }
        for ext in &f.extensions {
            let clean = ext.trim().trim_start_matches('.');
            if clean.is_empty() {
                continue;
            }
            for pat in [
                format!("*.{}", clean.to_lowercase()),
                format!("*.{}", clean.to_uppercase()),
            ] {
                if let Ok(cpat) = CString::new(pat) {
                    add_pat(gf, cpat.as_ptr());
                }
            }
        }
        add_f(dialog, gf);
    }

    if !filters.is_empty() {
        let all_f = new_f();
        if !all_f.is_null() {
            if let Ok(cname) = CString::new("所有文件") {
                set_name(all_f, cname.as_ptr());
            }
            if let Ok(cpat) = CString::new("*") {
                add_pat(all_f, cpat.as_ptr());
            }
            add_f(dialog, all_f);
        }
    }
}

unsafe extern "C" fn idle_open_dialog_cb(user_data: *mut c_void) -> c_int {
    let req = Box::from_raw(user_data as *mut OpenDialogReq);
    let result = run_open_dialog_on_gtk_thread(&req);
    let _ = req.tx.send(result);
    0 // G_SOURCE_REMOVE
}

unsafe fn run_open_dialog_on_gtk_thread(
    req: &OpenDialogReq,
) -> Result<Option<Vec<String>>, String> {
    let api = load_gui_api()?;
    let (Some(new_dlg), Some(add_btn), Some(run_dlg)) = (
        api.gtk_file_chooser_dialog_new,
        api.gtk_dialog_add_button,
        api.gtk_dialog_run,
    ) else {
        return Err("NO_NATIVE_DIALOG".to_string());
    };

    let c_title = CString::new(req.title.as_str()).unwrap_or_else(|_| CString::new("选择文件").unwrap());
    let parent = MAIN_WINDOW.load(Ordering::SeqCst);
    let action = if req.directory {
        GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER
    } else {
        GTK_FILE_CHOOSER_ACTION_OPEN
    };

    let dlg = new_dlg(c_title.as_ptr(), parent, action, ptr::null());
    if dlg.is_null() {
        return Err("NO_NATIVE_DIALOG".to_string());
    }

    if let Some(set_modal) = api.gtk_window_set_modal {
        set_modal(dlg, 1);
    }
    if let Ok(c_cancel) = CString::new("取消") {
        add_btn(dlg, c_cancel.as_ptr(), GTK_RESPONSE_CANCEL);
    }
    let ok_label = if req.directory { "选择" } else { "打开" };
    if let Ok(c_ok) = CString::new(ok_label) {
        add_btn(dlg, c_ok.as_ptr(), GTK_RESPONSE_ACCEPT);
    }
    if let Some(set_def) = api.gtk_dialog_set_default_response {
        set_def(dlg, GTK_RESPONSE_ACCEPT);
    }

    if !req.directory {
        if req.multiple {
            if let Some(set_mul) = api.gtk_file_chooser_set_select_multiple {
                set_mul(dlg, 1);
            }
        }
        attach_filters(api, dlg, &req.filters);
    }

    let resp = run_dlg(dlg);
    let out = if resp == GTK_RESPONSE_ACCEPT || resp == GTK_RESPONSE_OK {
        if !req.directory && req.multiple {
            if let Some(get_list) = api.gtk_file_chooser_get_filenames {
                let list = get_list(dlg);
                let mut paths = Vec::new();
                let mut cur = list;
                while !cur.is_null() {
                    let data = (*cur).data as *mut c_char;
                    if !data.is_null() {
                        let s = CStr::from_ptr(data).to_string_lossy().into_owned();
                        if !s.is_empty() {
                            paths.push(s);
                        }
                        (api.g_free)(data as *mut c_void);
                    }
                    cur = (*cur).next;
                }
                if !list.is_null() {
                    (api.g_slist_free)(list);
                }
                if paths.is_empty() { None } else { Some(paths) }
            } else {
                None
            }
        } else if let Some(get_one) = api.gtk_file_chooser_get_filename {
            let p = get_one(dlg);
            if !p.is_null() {
                let s = CStr::from_ptr(p).to_string_lossy().into_owned();
                (api.g_free)(p as *mut c_void);
                if s.is_empty() { None } else { Some(vec![s]) }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    (api.gtk_widget_destroy)(dlg);
    Ok(out)
}

unsafe extern "C" fn idle_save_dialog_cb(user_data: *mut c_void) -> c_int {
    let req = Box::from_raw(user_data as *mut SaveDialogReq);
    let result = run_save_dialog_on_gtk_thread(&req);
    let _ = req.tx.send(result);
    0 // G_SOURCE_REMOVE
}

unsafe fn run_save_dialog_on_gtk_thread(req: &SaveDialogReq) -> Result<Option<String>, String> {
    let api = load_gui_api()?;
    let (Some(new_dlg), Some(add_btn), Some(run_dlg), Some(get_one)) = (
        api.gtk_file_chooser_dialog_new,
        api.gtk_dialog_add_button,
        api.gtk_dialog_run,
        api.gtk_file_chooser_get_filename,
    ) else {
        return Err("NO_NATIVE_DIALOG".to_string());
    };

    let c_title = CString::new(req.title.as_str()).unwrap_or_else(|_| CString::new("保存文件").unwrap());
    let parent = MAIN_WINDOW.load(Ordering::SeqCst);
    let dlg = new_dlg(
        c_title.as_ptr(),
        parent,
        GTK_FILE_CHOOSER_ACTION_SAVE,
        ptr::null(),
    );
    if dlg.is_null() {
        return Err("NO_NATIVE_DIALOG".to_string());
    }

    if let Some(set_modal) = api.gtk_window_set_modal {
        set_modal(dlg, 1);
    }
    if let Ok(c_cancel) = CString::new("取消") {
        add_btn(dlg, c_cancel.as_ptr(), GTK_RESPONSE_CANCEL);
    }
    if let Ok(c_save) = CString::new("保存") {
        add_btn(dlg, c_save.as_ptr(), GTK_RESPONSE_ACCEPT);
    }
    if let Some(set_def) = api.gtk_dialog_set_default_response {
        set_def(dlg, GTK_RESPONSE_ACCEPT);
    }
    if let Some(set_ow) = api.gtk_file_chooser_set_do_overwrite_confirmation {
        set_ow(dlg, 1);
    }

    // 预填默认目录与文件名
    if let Some(ref dp) = req.default_path {
        if !dp.is_empty() {
            let p = Path::new(dp);
            if let Some(parent_dir) = p.parent() {
                if !parent_dir.as_os_str().is_empty() && parent_dir.exists() {
                    if let Some(set_dir) = api.gtk_file_chooser_set_current_folder {
                        if let Ok(c_dir) = CString::new(parent_dir.to_string_lossy().as_bytes()) {
                            let _ = set_dir(dlg, c_dir.as_ptr());
                        }
                    }
                } else if let Some(dl) = dirs::download_dir().or_else(dirs::home_dir) {
                    if let Some(set_dir) = api.gtk_file_chooser_set_current_folder {
                        if let Ok(c_dir) = CString::new(dl.to_string_lossy().as_bytes()) {
                            let _ = set_dir(dlg, c_dir.as_ptr());
                        }
                    }
                }
            }
            if let Some(fname) = p.file_name() {
                if let Some(set_name) = api.gtk_file_chooser_set_current_name {
                    if let Ok(c_name) = CString::new(fname.to_string_lossy().as_bytes()) {
                        set_name(dlg, c_name.as_ptr());
                    }
                }
            }
        }
    } else if let Some(dl) = dirs::download_dir().or_else(dirs::home_dir) {
        if let Some(set_dir) = api.gtk_file_chooser_set_current_folder {
            if let Ok(c_dir) = CString::new(dl.to_string_lossy().as_bytes()) {
                let _ = set_dir(dlg, c_dir.as_ptr());
            }
        }
    }

    attach_filters(api, dlg, &req.filters);

    let resp = run_dlg(dlg);
    let out = if resp == GTK_RESPONSE_ACCEPT || resp == GTK_RESPONSE_OK {
        let p = get_one(dlg);
        if !p.is_null() {
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (api.g_free)(p as *mut c_void);
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        }
    } else {
        None
    };

    (api.gtk_widget_destroy)(dlg);
    Ok(out)
}

/// 当原生 GTK3 窗口处于运行状态时，调用进程内 `GtkFileChooserDialog` 打开文件/目录
pub fn gtk_open_dialog(
    title: Option<&str>,
    multiple: bool,
    directory: bool,
    filters: &[DialogFilter],
) -> Result<Option<Vec<String>>, String> {
    if !GTK_WINDOW_ACTIVE.load(Ordering::SeqCst) {
        return Err("NO_NATIVE_DIALOG".to_string());
    }
    let api = load_gui_api().map_err(|_| "NO_NATIVE_DIALOG".to_string())?;
    let (tx, rx) = mpsc::sync_channel(1);
    let req = Box::new(OpenDialogReq {
        title: title
            .unwrap_or(if directory { "选择目录" } else { "选择文件" })
            .to_string(),
        multiple,
        directory,
        filters: filters.to_vec(),
        tx,
    });
    unsafe {
        (api.g_idle_add)(idle_open_dialog_cb, Box::into_raw(req) as *mut c_void);
    }
    rx.recv_timeout(Duration::from_secs(600))
        .unwrap_or(Ok(None))
}

/// 当原生 GTK3 窗口处于运行状态时，调用进程内 `GtkFileChooserDialog` 另存为
pub fn gtk_save_dialog(
    title: Option<&str>,
    default_path: Option<&str>,
    filters: &[DialogFilter],
) -> Result<Option<String>, String> {
    if !GTK_WINDOW_ACTIVE.load(Ordering::SeqCst) {
        return Err("NO_NATIVE_DIALOG".to_string());
    }
    let api = load_gui_api().map_err(|_| "NO_NATIVE_DIALOG".to_string())?;
    let (tx, rx) = mpsc::sync_channel(1);
    let req = Box::new(SaveDialogReq {
        title: title.unwrap_or("保存文件").to_string(),
        default_path: default_path.map(|s| s.to_string()),
        filters: filters.to_vec(),
        tx,
    });
    unsafe {
        (api.g_idle_add)(idle_save_dialog_cb, Box::into_raw(req) as *mut c_void);
    }
    rx.recv_timeout(Duration::from_secs(600))
        .unwrap_or(Ok(None))
}
