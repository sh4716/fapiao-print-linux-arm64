//! Linux / 国产桌面系统（银河麒麟 V10 SP1 / 统信 UOS / OpenKylin 等）原生适配层：
//! - CUPS 打印机枚举与静默 PDF 直打（lp / lpstat）
//! - 系统文件与链接打开（xdg-open 及国产 PDF 阅读器兜底）
//! - 原生桌面文件/保存对话框（zenity / kdialog / yad / qarma）
//! - 自动拉起国产/开源桌面浏览器独立应用窗口（奇安信 / 360 / 统信 / Chromium / Firefox）
//! - 系统发行版信息读取（/etc/os-release）

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::pdf_engine::{PdfResult, PrinterInfo};

/// 构建带英文消息但保留 UTF-8 字符集的命令，避免银河麒麟 zh_CN.UTF-8 下
/// lpstat 输出中文前缀导致解析失败，同时不破坏中文打印机名称。
fn cups_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("LC_MESSAGES", "C");
    cmd.env("LANGUAGE", "C");
    // 保留 UTF-8 编码以正确输出中文打印机队列名
    if std::env::var("LC_CTYPE").is_err() && std::env::var("LANG").is_err() {
        cmd.env("LC_CTYPE", "C.UTF-8");
    }
    cmd
}

/// 读取 Linux 发行版可读名称（如 "Kylin Linux Desktop V10 (SP1)"）
pub fn detect_os_pretty_name() -> String {
    if let Ok(content) = std::fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
                return rest.trim().trim_matches('"').to_string();
            }
        }
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("NAME=") {
                return rest.trim().trim_matches('"').to_string();
            }
        }
    }
    format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH)
}

/// 获取默认打印机名称（CUPS lpstat -d，失败时回退 lpoptions / /etc/cups/printers.conf）
pub fn get_default_printer_name() -> Option<String> {
    if let Ok(output) = cups_cmd("lpstat").arg("-d").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                // "system default destination: HP_LaserJet"
                // 或中文本地化兜底 "系统默认目的地：xxx"
                if let Some(idx) = line.find(':').or_else(|| line.find('：')) {
                    let after = &line[idx + if line[idx..].starts_with('：') { 3 } else { 1 }..];
                    let name = after.trim();
                    if !name.is_empty()
                        && !name.contains("no system default")
                        && !name.contains("没有系统默认")
                    {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }

    // 兜底：解析 /etc/cups/printers.conf 中的 <DefaultPrinter name>
    if let Ok(conf) = std::fs::read_to_string("/etc/cups/printers.conf") {
        for line in conf.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("<DefaultPrinter ") {
                if let Some(name) = rest.strip_suffix('>') {
                    let name = name.trim();
                    if !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }

    // 再兜底：取列表中的第一台打印机
    list_printers().ok().and_then(|mut list| {
        if list.is_empty() {
            None
        } else {
            Some(list.remove(0).name)
        }
    })
}

/// 枚举 CUPS 可用打印机列表
pub fn list_printers() -> Result<Vec<PrinterInfo>, String> {
    let default_name = get_default_printer_name_raw();
    let mut names: Vec<String> = Vec::new();

    // 优先使用 lpstat -a：每行首列即队列名（与语言无关，最稳定）
    if let Ok(output) = cups_cmd("lpstat").arg("-a").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(first_token) = trimmed.split_whitespace().next() {
                    if !first_token.is_empty()
                        && first_token != "lpstat:"
                        && !names.iter().any(|n| n == first_token)
                    {
                        names.push(first_token.to_string());
                    }
                }
            }
        }
    }

    // 补充尝试 lpstat -p（部分 CUPS 配置仅列出 -p）
    if names.is_empty() {
        if let Ok(output) = cups_cmd("lpstat").arg("-p").output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                for line in stdout.lines() {
                    let trimmed = line.trim();
                    let candidate = if let Some(rest) = trimmed.strip_prefix("printer ") {
                        rest.split_whitespace().next()
                    } else if let Some(rest) = trimmed.strip_prefix("打印机 ") {
                        rest.split_whitespace().next()
                    } else {
                        None
                    };
                    if let Some(name) = candidate {
                        if !name.is_empty() && !names.iter().any(|n| n == name) {
                            names.push(name.to_string());
                        }
                    }
                }
            }
        }
    }

    // 兜底：直接解析 /etc/cups/printers.conf（仅读，无权限时静默跳过）
    if names.is_empty() {
        if let Ok(conf) = std::fs::read_to_string("/etc/cups/printers.conf") {
            for line in conf.lines() {
                let trimmed = line.trim();
                let extracted = trimmed
                    .strip_prefix("<DefaultPrinter ")
                    .or_else(|| trimmed.strip_prefix("<Printer "))
                    .and_then(|r| r.strip_suffix('>'))
                    .map(|s| s.trim());
                if let Some(name) = extracted {
                    if !name.is_empty() && !names.iter().any(|n| n == name) {
                        names.push(name.to_string());
                    }
                }
            }
        }
    }

    let result = names
        .into_iter()
        .map(|name| {
            let is_default = default_name
                .as_ref()
                .map_or(false, |dn| dn == &name);
            PrinterInfo { name, is_default }
        })
        .collect();

    Ok(result)
}

/// 仅查询显式默认打印机（不递归调用 list_printers）
fn get_default_printer_name_raw() -> Option<String> {
    if let Ok(output) = cups_cmd("lpstat").arg("-d").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                if let Some(idx) = line.find(':').or_else(|| line.find('：')) {
                    let after = &line[idx + if line[idx..].starts_with('：') { 3 } else { 1 }..];
                    let name = after.trim();
                    if !name.is_empty()
                        && !name.contains("no system default")
                        && !name.contains("没有系统默认")
                    {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    if let Ok(conf) = std::fs::read_to_string("/etc/cups/printers.conf") {
        for line in conf.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("<DefaultPrinter ") {
                if let Some(name) = rest.strip_suffix('>') {
                    let name = name.trim();
                    if !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    None
}

/// 推断 CUPS 纸张名称（A4/A5/B5/A3/A6/Letter/Legal 或 Custom.WxHmm）
fn infer_cups_media(w_mm: f32, h_mm: f32) -> String {
    let sizes: [(f32, f32, &str); 8] = [
        (210.0, 297.0, "A4"),
        (148.0, 210.0, "A5"),
        (105.0, 148.0, "A6"),
        (297.0, 420.0, "A3"),
        (176.0, 250.0, "B5"),
        (182.0, 257.0, "JIS-B5"),
        (216.0, 279.0, "Letter"),
        (216.0, 356.0, "Legal"),
    ];
    for (sw, sh, name) in &sizes {
        if ((w_mm - sw).abs() < 2.5 && (h_mm - sh).abs() < 2.5)
            || ((w_mm - sh).abs() < 2.5 && (h_mm - sw).abs() < 2.5)
        {
            return (*name).to_string();
        }
    }
    // CUPS 自定义纸张统一以短边×长边传入，PDF 自身 MediaBox 控制横纵方向
    let short_side = w_mm.min(h_mm).max(20.0);
    let long_side = w_mm.max(h_mm).max(20.0);
    format!("Custom.{:.1}x{:.1}mm", short_side, long_side)
}

/// 通过 CUPS `lp` 原生静默打印 PDF（Linux / 银河麒麟标准打印路径）
pub fn cups_print_pdf(
    pdf_path: &Path,
    printer_name: Option<&str>,
    copies: u32,
    duplex: bool,
    collate: bool,
    color_mode: &str,
    paper_w_mm: f32,
    paper_h_mm: f32,
) -> Result<PdfResult, String> {
    if !pdf_path.exists() {
        return Err(format!("PDF 文件不存在: {}", pdf_path.display()));
    }

    let resolved_printer = match printer_name {
        Some(name) if !name.trim().is_empty() => name.trim().to_string(),
        _ => get_default_printer_name().ok_or_else(|| {
            "未找到可用打印机，请在系统「打印机」设置中添加打印机并设为默认，或在打印面板手动选择。".to_string()
        })?,
    };

    let mut cmd = cups_cmd("lp");
    cmd.arg("-d").arg(&resolved_printer);
    cmd.arg("-t").arg("发票酱");

    if copies > 1 {
        cmd.arg("-n").arg(copies.to_string());
        if collate {
            cmd.arg("-o").arg("collate=true");
        }
    }

    // 显式指定单面 / 双面，避免沿用打印机默认设置（同 issue #63）
    if duplex {
        cmd.arg("-o").arg("sides=two-sided-long-edge");
    } else {
        cmd.arg("-o").arg("sides=one-sided");
    }

    // 色彩模式（同时下发 IPP 标准 print-color-mode 与传统 PPD ColorModel，兼容国产/老旧驱动）
    match color_mode {
        "grayscale" | "monochrome" | "bw" => {
            cmd.arg("-o").arg("print-color-mode=monochrome");
            cmd.arg("-o").arg("ColorModel=Gray");
        }
        "color" => {
            cmd.arg("-o").arg("print-color-mode=color");
        }
        _ => {}
    }

    // 纸张规格（不加 fit-to-page，保持与排版毫米尺寸 1:1 精确输出）
    if paper_w_mm > 0.0 && paper_h_mm > 0.0 {
        let media = infer_cups_media(paper_w_mm, paper_h_mm);
        cmd.arg("-o").arg(format!("media={}", media));
    }

    cmd.arg("--").arg(pdf_path);

    log::info!(
        "CUPS lp print: printer={}, copies={}, duplex={}, collate={}, color={}, paper={}x{}mm, file={}",
        resolved_printer, copies, duplex, collate, color_mode, paper_w_mm, paper_h_mm, pdf_path.display()
    );

    let output = cmd.output().map_err(|e| {
        format!(
            "调用系统 CUPS 打印命令 (lp) 失败: {}。请确认系统打印服务 (cups) 已启动。",
            e
        )
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("退出码 {:?}", output.status.code())
        };
        return Err(format!("CUPS 打印失败（{}）: {}", resolved_printer, detail));
    }

    let job_hint = if !stdout.is_empty() {
        format!("（{}）", stdout)
    } else {
        String::new()
    };

    Ok(PdfResult {
        success: true,
        message: format!("已提交到打印机「{}」{}", resolved_printer, job_hint),
        pdf_path: Some(pdf_path.to_string_lossy().to_string()),
        warnings: None,
    })
}

/// 检查 CUPS 工具是否可用
pub fn check_cups_available() -> bool {
    Command::new("lp")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
        || which_in_path("lp").is_some()
}

/// 使用系统默认程序打开本地文件、目录或 URL（非阻塞）
pub fn open_with_system(target: &str) -> Result<(), String> {
    if which_in_path("xdg-open").is_some() {
        Command::new("xdg-open")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("无法调用 xdg-open 打开 '{}': {}", target, e))?;
        return Ok(());
    }

    // 兜底：若目标为 PDF，尝试常见国产/Linux PDF 阅读器
    if target.to_ascii_lowercase().ends_with(".pdf") {
        let viewers = [
            "atril",
            "evince",
            "okular",
            "wpspdf",
            "foxitreader",
            "qaxbrowser-safe",
            "chromium",
            "chromium-browser",
        ];
        for v in &viewers {
            if let Some(bin) = which_in_path(v) {
                if Command::new(bin)
                    .arg(target)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .is_ok()
                {
                    return Ok(());
                }
            }
        }
    }

    Err(format!("系统未找到 xdg-open，无法自动打开: {}", target))
}

/// 在 PATH 或绝对路径中查找可执行文件
pub fn which_in_path(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() {
        return if p.is_file() { Some(p.to_path_buf()) } else { None };
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// 过滤器定义（与 Tauri dialog plugin 参数一致）
#[derive(Debug, Clone)]
pub struct DialogFilter {
    pub name: String,
    pub extensions: Vec<String>,
}

/// 调用 Linux / 麒麟桌面原生「打开文件/目录」对话框（zenity / kdialog / yad / qarma）
/// 返回：
/// - `Ok(Some(paths))`: 用户选择的真实磁盘路径列表
/// - `Ok(None)`: 用户取消
/// - `Err("NO_NATIVE_DIALOG")`: 系统无图形对话框工具（调用方可回退浏览器文件选择器）
pub fn native_open_dialog(
    title: Option<&str>,
    multiple: bool,
    directory: bool,
    filters: &[DialogFilter],
) -> Result<Option<Vec<String>>, String> {
    let title_str = title.unwrap_or(if directory { "选择目录" } else { "选择文件" });

    if let Some(zenity) = which_in_path("zenity") {
        let mut cmd = Command::new(zenity);
        cmd.arg("--file-selection");
        cmd.arg(format!("--title={}", title_str));
        if directory {
            cmd.arg("--directory");
        } else {
            if multiple {
                cmd.arg("--multiple");
                cmd.arg("--separator=\n");
            }
            for f in filters {
                if !f.extensions.is_empty() {
                    let pats: Vec<String> = f
                        .extensions
                        .iter()
                        .flat_map(|ext| {
                            let e = ext.trim_start_matches('.');
                            vec![format!("*.{}", e.to_lowercase()), format!("*.{}", e.to_uppercase())]
                        })
                        .collect();
                    cmd.arg(format!("--file-filter={} | {}", f.name, pats.join(" ")));
                }
            }
            if !filters.is_empty() {
                cmd.arg("--file-filter=所有文件 | *");
            }
        }

        let output = cmd
            .output()
            .map_err(|e| format!("启动 zenity 失败: {}", e))?;
        if !output.status.success() {
            return Ok(None); // 退出码 1/5 表示用户取消
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let paths: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        return Ok(if paths.is_empty() { None } else { Some(paths) });
    }

    if let Some(kdialog) = which_in_path("kdialog") {
        let mut cmd = Command::new(kdialog);
        cmd.arg("--title").arg(title_str);
        if directory {
            cmd.arg("--getexistingdirectory");
            cmd.arg(dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")));
        } else {
            cmd.arg("--getopenfilename");
            if multiple {
                cmd.arg("--multiple");
                cmd.arg("--separate-output");
            }
            cmd.arg(dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")));
            if !filters.is_empty() {
                let mut parts = Vec::new();
                for f in filters {
                    let pats: Vec<String> = f
                        .extensions
                        .iter()
                        .map(|e| format!("*.{}", e.trim_start_matches('.')))
                        .collect();
                    parts.push(format!("{} ({})", f.name, pats.join(" ")));
                }
                cmd.arg(parts.join(";;"));
            }
        }
        let output = cmd
            .output()
            .map_err(|e| format!("启动 kdialog 失败: {}", e))?;
        if !output.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let paths: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        return Ok(if paths.is_empty() { None } else { Some(paths) });
    }

    if let Some(yad) = which_in_path("yad") {
        let mut cmd = Command::new(yad);
        cmd.arg("--file");
        cmd.arg(format!("--title={}", title_str));
        if directory {
            cmd.arg("--directory");
        } else if multiple {
            cmd.arg("--multiple");
            cmd.arg("--separator=\n");
        }
        let output = cmd.output().map_err(|e| format!("启动 yad 失败: {}", e))?;
        if !output.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let paths: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        return Ok(if paths.is_empty() { None } else { Some(paths) });
    }

    Err("NO_NATIVE_DIALOG".to_string())
}

/// 调用 Linux / 麒麟桌面原生「另存为」对话框
pub fn native_save_dialog(
    title: Option<&str>,
    default_path: Option<&str>,
    filters: &[DialogFilter],
) -> Result<Option<String>, String> {
    let title_str = title.unwrap_or("保存文件");

    if let Some(zenity) = which_in_path("zenity") {
        let mut cmd = Command::new(zenity);
        cmd.arg("--file-selection");
        cmd.arg("--save");
        cmd.arg("--confirm-overwrite");
        cmd.arg(format!("--title={}", title_str));
        if let Some(dp) = default_path {
            if !dp.is_empty() {
                cmd.arg(format!("--filename={}", dp));
            }
        }
        for f in filters {
            if !f.extensions.is_empty() {
                let pats: Vec<String> = f
                    .extensions
                    .iter()
                    .map(|e| format!("*.{}", e.trim_start_matches('.')))
                    .collect();
                cmd.arg(format!("--file-filter={} | {}", f.name, pats.join(" ")));
            }
        }
        let output = cmd
            .output()
            .map_err(|e| format!("启动 zenity 保存对话框失败: {}", e))?;
        if !output.status.success() {
            return Ok(None);
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Ok(if path.is_empty() { None } else { Some(path) });
    }

    if let Some(kdialog) = which_in_path("kdialog") {
        let mut cmd = Command::new(kdialog);
        cmd.arg("--title").arg(title_str);
        cmd.arg("--getsavefilename");
        cmd.arg(default_path.unwrap_or(""));
        let output = cmd
            .output()
            .map_err(|e| format!("启动 kdialog 保存对话框失败: {}", e))?;
        if !output.status.success() {
            return Ok(None);
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Ok(if path.is_empty() { None } else { Some(path) });
    }

    if let Some(yad) = which_in_path("yad") {
        let mut cmd = Command::new(yad);
        cmd.arg("--file");
        cmd.arg("--save");
        cmd.arg("--confirm-overwrite");
        cmd.arg(format!("--title={}", title_str));
        if let Some(dp) = default_path {
            if !dp.is_empty() {
                cmd.arg(format!("--filename={}", dp));
            }
        }
        let output = cmd
            .output()
            .map_err(|e| format!("启动 yad 保存对话框失败: {}", e))?;
        if !output.status.success() {
            return Ok(None);
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Ok(if path.is_empty() { None } else { Some(path) });
    }

    Err("NO_NATIVE_DIALOG".to_string())
}

/// 检测桌面原生文件对话框工具
pub fn detect_dialog_tool() -> Option<&'static str> {
    for tool in ["zenity", "kdialog", "yad"] {
        if which_in_path(tool).is_some() {
            return Some(tool);
        }
    }
    None
}

/// 检测国产/Linux 桌面浏览器，返回 (可执行路径, 是否支持 Chromium `--app=` 独立窗口模式)
pub fn detect_desktop_browser() -> Option<(PathBuf, bool)> {
    // 1. 允许用户通过环境变量显式指定浏览器
    if let Ok(custom) = std::env::var("TICKETCHAN_BROWSER") {
        let custom = custom.trim();
        if !custom.is_empty() {
            if let Some(p) = which_in_path(custom) {
                let lower = p.to_string_lossy().to_lowercase();
                let is_chromium = !lower.contains("firefox") && !lower.contains("xdg-open");
                return Some((p, is_chromium));
            }
        }
    }

    // 2. 国产信创及主流 Chromium 内核浏览器（支持 --app 独立桌面应用窗口，无标签栏地址栏）
    let chromium_candidates = [
        // 银河麒麟 V10 SP1 预装奇安信可信浏览器
        "/usr/bin/qaxbrowser-safe",
        "qaxbrowser-safe",
        "/opt/apps/com.qianxin.browser/files/bin/qaxbrowser-safe",
        "qaxbrowser",
        // 360 安全浏览器（国产政企常见）
        "/usr/bin/browser360-cn-stable",
        "browser360-cn-stable",
        "/usr/bin/browser360-cn",
        "browser360-cn",
        // 统信 UOS 浏览器
        "/usr/bin/uos-browser-stable",
        "uos-browser-stable",
        "uos-browser",
        // 标准 Chromium / Chrome / Edge
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
        "microsoft-edge",
        "microsoft-edge-stable",
    ];
    for cand in &chromium_candidates {
        if let Some(p) = which_in_path(cand) {
            return Some((p, true));
        }
    }

    // 3. Firefox 兜底
    for cand in ["firefox", "firefox-esr", "firefox-kylin"] {
        if let Some(p) = which_in_path(cand) {
            return Some((p, false));
        }
    }

    // 4. xdg-open 最终兜底
    if let Some(p) = which_in_path("xdg-open") {
        return Some((p, false));
    }

    None
}

/// 判断当前是否以 root (uid=0) 运行（部分内网/测试终端会以 root 登录桌面）
fn is_running_as_root() -> bool {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                if let Some(euid) = rest.split_whitespace().nth(1) {
                    return euid == "0";
                }
            }
        }
    }
    false
}

/// 自动拉起桌面应用窗口（优先 Chromium `--app=` 独立窗口模式）
pub fn launch_desktop_browser(url: &str) -> Result<String, String> {
    let (bin, supports_app) = detect_desktop_browser()
        .ok_or_else(|| "未检测到可用桌面浏览器，请手动在浏览器中打开上述地址".to_string())?;

    let mut cmd = Command::new(&bin);
    if supports_app {
        // 独立配置目录：既保留用户的 localStorage 偏好设置，又避免与用户日常浏览器共享进程
        // 导致 --app 参数被忽略或复用普通标签页。
        let profile_dir = dirs::data_local_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir)
            .join("ticketchan")
            .join("browser-profile");
        let _ = std::fs::create_dir_all(&profile_dir);

        cmd.arg(format!("--app={}", url));
        cmd.arg("--window-size=1280,800");
        cmd.arg("--class=ticketchan");
        cmd.arg(format!("--user-data-dir={}", profile_dir.display()));
        cmd.arg("--no-first-run");
        cmd.arg("--no-default-browser-check");
        cmd.arg("--disable-sync");
        cmd.arg("--disable-background-networking");
        if is_running_as_root() {
            cmd.arg("--no-sandbox");
        }
    } else {
        cmd.arg(url);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    cmd.spawn()
        .map_err(|e| format!("启动浏览器 {} 失败: {}", bin.display(), e))?;

    Ok(bin.display().to_string())
}
