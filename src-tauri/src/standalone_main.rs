//! 发票酱 — 国产化零依赖离线独立版主入口
//!
//! 兼容系统：银河麒麟 V10 / V10 SP1 / V11、统信 UOS V20 (1043–1070)、OpenKylin、
//! 通用 Debian/Ubuntu Linux（ARM64 飞腾/鲲鹏 & x86_64 海光/兆芯/通用）
//!
//! 窗口策略：
//! - 默认优先通过运行时 `dlopen` 加载系统预装的 `libgtk-3.so.0` + `libwebkit2gtk-4.1/4.0`
//!   弹出独立原生桌面窗口与原生文件对话框（零编译期 GUI 依赖，不强制打开外部浏览器）。
//! - 若系统无 WebKit2GTK 或处于无头/远程环境，自动回退桌面浏览器窗口或本地服务模式。
//!
//! 命令行参数：
//!   --port <端口>     指定本地监听端口（默认优先 18960，0 表示系统随机分配）
//!   --bind <地址>     指定监听地址（默认 127.0.0.1；内网共享可设为 0.0.0.0）
//!   --browser         强制使用系统桌面浏览器打开，不启动原生 GTK/WebKit 窗口
//!   --no-browser      仅启动本地服务，不弹出任何窗口（同时禁用自动退出）
//!   --keep-alive      关闭窗口后保持后台进程常驻（仅浏览器模式生效）
//!   --self-check      离线环境自检（架构、PDFium、中文字体、CUPS、OCR、WebKit2GTK）
//!   --version / -V    打印版本号
//!   --help / -h       打印帮助

#[cfg(unix)]
use app_lib::standalone_server::start_server;
use app_lib::standalone_server::{run_server, ServerConfig};

fn print_help() {
    println!(
        "发票酱 v{} 国产化离线独立版 ({}/{})\n\n\
用法:\n\
  ticketchan-kylin [选项]\n\n\
选项:\n\
  --port <PORT>   指定监听端口（默认优先 18960，传 0 自动分配随机端口）\n\
  --bind <IP>     指定监听地址（默认 127.0.0.1）\n\
  --browser       强制使用桌面浏览器窗口而非原生 GTK/WebKit 窗口\n\
  --no-browser    仅启动本地服务，不自动弹窗（常驻模式）\n\
  --keep-alive    关闭浏览器窗口后不自动退出后台服务\n\
  --self-check    运行国产化离线环境自检并退出\n\
  -V, --version   显示版本信息\n\
  -h, --help      显示本帮助信息\n\n\
环境变量:\n\
  TICKETCHAN_BROWSER       指定 --browser 回退模式的浏览器路径\n\
  TICKETCHAN_PDFIUM_PATH   指定 libpdfium.so 路径\n\
  TICKETCHAN_FONT_PATH     指定中文字体 .ttf/.ttc 路径\n\
  TICKETCHAN_DEVTOOLS=1    在原生窗口中启用 WebKit 开发者工具",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
}

#[cfg(unix)]
fn find_bundled_icon() -> Option<std::path::PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))?;
    for rel in ["icon.png", "icons/128x128.png", "../share/ticketchan/icon.png"] {
        let cand = exe_dir.join(rel);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn run_self_check() -> i32 {
    println!("============================================================");
    println!(
        "  发票酱 v{} — 国产化离线环境自检",
        env!("CARGO_PKG_VERSION")
    );
    println!("============================================================");
    println!(
        "[版本] {} ({})",
        env!("CARGO_PKG_VERSION"),
        if cfg!(feature = "ocr") { "OCR 完整版" } else { "轻量版" }
    );
    #[cfg(unix)]
    println!(
        "[系统] {} | 架构: {}",
        app_lib::linux_print::detect_os_pretty_name(),
        std::env::consts::ARCH
    );
    #[cfg(not(unix))]
    println!("[系统] {} | 架构: {}", std::env::consts::OS, std::env::consts::ARCH);

    let mut has_error = false;

    // 1. PDFium 动态库实际加载测试
    match app_lib::pdfium_print::verify_pdfium_loadable() {
        Ok(path) => println!("[OK]   PDFium 渲染引擎已加载: {}", path),
        Err(e) => {
            println!("[FAIL] PDFium 渲染引擎加载失败: {}", e);
            has_error = true;
        }
    }

    // 2. 中文字体检测
    match app_lib::pdf_engine::find_system_font_path() {
        Some(path) => println!("[OK]   中文字体可用: {}", path.display()),
        None => println!("[WARN] 未检测到中文字体（页脚/水印/粘贴单文字将不显示，建议放入 fonts/ 目录）"),
    }

    // 3. OCR 模型文件检测
    if cfg!(feature = "ocr") {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let models = [
            "PP-OCRv6_small_det.mnn",
            "PP-OCRv6_small_rec.mnn",
            "ppocr_keys_v6_small.txt",
        ];
        let mut all_models = true;
        for m in &models {
            let ok = exe_dir.join("models").join(m).exists()
                || exe_dir.join(m).exists()
                || exe_dir.join("../share/ticketchan/models").join(m).exists();
            if !ok {
                println!("[FAIL] 缺少 OCR 离线模型文件: models/{}", m);
                all_models = false;
                has_error = true;
            }
        }
        if all_models {
            println!("[OK]   PP-OCRv6 离线模型完整");
        }
    } else {
        println!("[INFO] 当前为轻量版（不含图片 OCR，PDF/OFD/XML 电子发票文字层直提已启用）");
    }

    // 4. 打印系统检测
    match app_lib::pdf_engine::list_printers() {
        Ok(printers) if !printers.is_empty() => {
            let names: Vec<String> = printers
                .iter()
                .map(|p| {
                    if p.is_default {
                        format!("{} (默认)", p.name)
                    } else {
                        p.name.clone()
                    }
                })
                .collect();
            println!("[OK]   检测到 {} 台系统打印机: {}", printers.len(), names.join(", "));
        }
        Ok(_) => println!("[WARN] 当前系统未配置打印机（仍可正常排版、预览并导出 PDF）"),
        Err(e) => println!("[WARN] 打印机枚举异常: {}", e),
    }

    // 5. 原生桌面窗口引擎（GTK3 + WebKit2GTK 4.1/4.0）与回退浏览器检测
    #[cfg(unix)]
    {
        match app_lib::linux_webview::probe_native_webview() {
            Ok(info) => {
                let ver = match info.webkit_version {
                    Some((maj, min, mic)) => format!("WebKitGTK {}.{}.{}", maj, min, mic),
                    None => "WebKitGTK".to_string(),
                };
                let disp = if info.has_display {
                    "图形环境已就绪"
                } else {
                    "当前终端无 DISPLAY，在桌面环境双击启动将自动弹出原生窗口"
                };
                println!(
                    "[OK]   原生桌面窗口引擎: {} ({}) + GTK3原生文件对话框 [{}]",
                    info.webkit_soname, ver, disp
                );
            }
            Err(e) => {
                println!(
                    "[INFO] 原生 GTK/WebKit 窗口不可用（{}），启动时将自动回退桌面浏览器模式",
                    e
                );
                match app_lib::linux_print::detect_desktop_browser() {
                    Some((bin, is_app)) => println!(
                        "[OK]   回退桌面浏览器: {} ({})",
                        bin.display(),
                        if is_app { "支持 --app 独立窗口模式" } else { "普通窗口模式" }
                    ),
                    None => println!("[WARN] 未检测到桌面浏览器，请手动在浏览器中打开本地地址"),
                }
                match app_lib::linux_print::detect_dialog_tool() {
                    Some(tool) => println!("[OK]   外部文件对话框工具: {}", tool),
                    None => println!("[INFO] 未检测到 zenity/kdialog，回退模式将使用浏览器文件选择"),
                }
            }
        }
    }

    println!("============================================================");
    if has_error {
        println!("自检存在关键错误，请检查离线包完整性。");
        1
    } else {
        println!("自检通过，可离线运行！");
        0
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bind_addr = "127.0.0.1".to_string();
    let mut port: Option<u16> = None;
    let mut force_browser = false;
    let mut no_browser = false;
    let mut keep_alive = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "-V" | "--version" => {
                println!(
                    "ticketchan-kylin {} ({}/{})",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                );
                return;
            }
            "--self-check" => {
                std::process::exit(run_self_check());
            }
            "--browser" => {
                force_browser = true;
            }
            "--no-browser" => {
                no_browser = true;
                keep_alive = true;
            }
            "--keep-alive" => {
                keep_alive = true;
            }
            "--port" => {
                if let Some(val) = args.get(i + 1) {
                    let parsed: u16 = val.parse().unwrap_or_else(|_| {
                        eprintln!("无效端口: {}", val);
                        std::process::exit(2);
                    });
                    port = Some(parsed);
                    i += 1;
                }
            }
            "--bind" => {
                if let Some(val) = args.get(i + 1) {
                    bind_addr = val.clone();
                    i += 1;
                }
            }
            other => {
                eprintln!("未知参数: {}（使用 --help 查看帮助）", other);
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("创建异步运行时失败");

    // 纯服务端模式（--no-browser）或显式浏览器模式（--browser）或非 Unix 平台
    #[cfg(unix)]
    let try_native_window = !no_browser && !force_browser;
    #[cfg(not(unix))]
    let try_native_window = {
        let _ = force_browser;
        false
    };

    if !try_native_window {
        let cfg = ServerConfig {
            bind_addr,
            port,
            auto_exit_on_close: !keep_alive && !no_browser,
            open_browser: !no_browser,
        };
        if let Err(e) = rt.block_on(run_server(cfg)) {
            eprintln!("启动失败: {}", e);
            std::process::exit(1);
        }
        return;
    }

    // Linux 桌面默认模式：后台启动本地 HTTP/SSE 服务，主线程弹出原生 GTK3 + WebKit2GTK 窗口
    #[cfg(unix)]
    {
        let cfg = ServerConfig {
            bind_addr,
            port,
            // 原生窗口生命周期由 GTK 主循环直接控制，暂不启用 SSE 断连自动退出
            auto_exit_on_close: false,
            open_browser: false,
        };

        let server = match rt.block_on(start_server(cfg)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("启动本地服务失败: {}", e);
                std::process::exit(1);
            }
        };

        let launch_url = server.launch_url.clone();
        let icon_path = find_bundled_icon();
        let win_title = format!("发票酱 v{}", env!("CARGO_PKG_VERSION"));

        match app_lib::linux_webview::run_native_window(
            &launch_url,
            &win_title,
            icon_path.as_deref(),
        ) {
            Ok(()) => {
                // 用户关闭原生窗口：优雅停止本地服务并清理临时目录
                server.trigger_shutdown();
                let _ = rt.block_on(server.wait());
            }
            Err(reason) => {
                eprintln!("提示: 原生窗口未启用（{}），自动回退桌面浏览器模式...", reason);
                server.set_sse_watchdog(!keep_alive);
                match app_lib::linux_print::launch_desktop_browser(&launch_url) {
                    Ok(browser) => println!("已拉起桌面浏览器窗口: {}", browser),
                    Err(e) => eprintln!("提示: {}（请手动复制上方地址到浏览器打开）", e),
                }
                if let Err(e) = rt.block_on(server.wait()) {
                    eprintln!("本地服务异常退出: {}", e);
                    std::process::exit(1);
                }
            }
        }
    }
}
