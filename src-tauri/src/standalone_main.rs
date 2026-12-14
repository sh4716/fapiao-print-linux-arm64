//! 发票酱 — 国产化零依赖离线独立版主入口（银河麒麟 V10 SP1 / 飞腾 D3000 aarch64 等）
//!
//! 命令行参数：
//!   --port <端口>     指定本地监听端口（默认 0，自动分配空闲端口）
//!   --bind <地址>     指定监听地址（默认 127.0.0.1；内网共享可设为 0.0.0.0）
//!   --no-browser      仅启动本地服务，不自动打开浏览器窗口（同时禁用自动退出）
//!   --keep-alive      关闭窗口后保持后台进程常驻
//!   --self-check      离线环境自检（架构、PDFium、中文字体、CUPS 打印机、OCR 模型、桌面浏览器）
//!   --version / -V    打印版本号
//!   --help / -h       打印帮助

use app_lib::standalone_server::{run_server, ServerConfig};

fn print_help() {
    println!(
        "发票酱 v{} 国产化离线独立版 ({}/{})\n\n\
用法:\n\
  ticketchan-kylin [选项]\n\n\
选项:\n\
  --port <PORT>   指定监听端口（默认自动分配）\n\
  --bind <IP>     指定监听地址（默认 127.0.0.1）\n\
  --no-browser    不自动拉起桌面浏览器窗口（常驻模式）\n\
  --keep-alive    关闭应用窗口后不自动退出后台服务\n\
  --self-check    运行国产化离线环境自检并退出\n\
  -V, --version   显示版本信息\n\
  -h, --help      显示本帮助信息\n\n\
环境变量:\n\
  TICKETCHAN_BROWSER       指定启动的浏览器路径（如 /usr/bin/qaxbrowser-safe）\n\
  TICKETCHAN_PDFIUM_PATH   指定 libpdfium.so 路径\n\
  TICKETCHAN_FONT_PATH     指定中文字体 .ttf/.ttc 路径",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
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

    // 5. 桌面浏览器与原生文件对话框检测（Linux）
    #[cfg(unix)]
    {
        match app_lib::linux_print::detect_desktop_browser() {
            Some((bin, is_app)) => println!(
                "[OK]   桌面浏览器: {} ({})",
                bin.display(),
                if is_app { "支持 --app 独立窗口模式" } else { "普通窗口模式" }
            ),
            None => println!("[WARN] 未检测到桌面浏览器，请手动在浏览器中打开本地地址"),
        }
        match app_lib::linux_print::detect_dialog_tool() {
            Some(tool) => println!("[OK]   原生文件对话框工具: {}（支持真实路径与批量重命名）", tool),
            None => println!("[INFO] 未检测到 zenity/kdialog，将自动使用浏览器内置文件选择与下载"),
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
    let mut port: u16 = 0;
    let mut open_browser = true;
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
            "--no-browser" => {
                open_browser = false;
                keep_alive = true;
            }
            "--keep-alive" => {
                keep_alive = true;
            }
            "--port" => {
                if let Some(val) = args.get(i + 1) {
                    port = val.parse().unwrap_or_else(|_| {
                        eprintln!("无效端口: {}", val);
                        std::process::exit(2);
                    });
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

    let cfg = ServerConfig {
        bind_addr,
        port,
        auto_exit_on_close: !keep_alive,
        open_browser,
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("创建异步运行时失败");

    if let Err(e) = rt.block_on(run_server(cfg)) {
        eprintln!("启动失败: {}", e);
        std::process::exit(1);
    }
}
