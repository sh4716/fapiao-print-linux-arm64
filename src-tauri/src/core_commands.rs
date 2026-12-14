//! 与 UI 壳解耦的核心后端命令（同时供 Tauri 2 与国产化零依赖离线独立版复用）

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use crate::pdf_engine::{
    self, ClarityInfo, FileData, LayoutRenderRequest, PdfResult, PdfTextResult, PrinterInfo,
    ProgressFn, RenderedPage,
};
#[cfg(feature = "ocr")]
use crate::pdf_engine::{OcrResult, RenderedOcrPage};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrimImageResult {
    pub data_url: String,
    pub trim_box: Option<pdf_engine::TrimBox>,
}

pub fn open_invoice_files(paths: Vec<String>) -> Result<Vec<FileData>, String> {
    pdf_engine::read_invoice_files(paths)
}

pub fn parse_ofd(ofd_path: &str) -> Result<invoice_engine::OfdResult, String> {
    invoice_engine::parse_ofd_file(ofd_path)
}

pub fn parse_xml_invoice(xml_path: &str) -> Result<invoice_engine::XmlInvoiceInfo, String> {
    invoice_engine::parse_xml_invoice(xml_path)
}

pub fn open_ofd_images(ofd_path: &str) -> Result<Vec<FileData>, String> {
    let path = Path::new(ofd_path);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| name.clone());
    let size = path.metadata().ok().map(|m| m.len()).unwrap_or(0);

    let images = invoice_engine::extract_ofd_images_raw(ofd_path)?;
    let mut results = Vec::new();
    for (idx, img) in images.iter().enumerate() {
        let base_name = stem.as_str();
        results.push(FileData {
            name: if images.len() > 1 {
                format!("{}_第{}页.ofd", base_name, idx + 1)
            } else {
                name.clone()
            },
            ext: img.ext.clone(),
            size,
            data_url: img.data_url.clone(),
            path: None,
            orig_w: Some(img.width),
            orig_h: Some(img.height),
        });
    }
    Ok(results)
}

pub fn get_printers() -> Result<Vec<PrinterInfo>, String> {
    pdf_engine::list_printers()
}

pub fn render_pdf_pages(
    pdf_path: &str,
    dpi: Option<u32>,
    use_jpeg: Option<bool>,
) -> Result<Vec<RenderedPage>, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    let d = dpi.unwrap_or(pdf_engine::RENDER_DPI);
    let j = use_jpeg.unwrap_or(true);
    pdf_engine::render_pdf_pages(pdf_path, d, j)
}

pub fn render_pdf_pages_pdfium(
    pdf_path: &str,
    dpi: Option<u32>,
    use_jpeg: Option<bool>,
) -> Result<Vec<RenderedPage>, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    let d = dpi.unwrap_or(pdf_engine::RENDER_DPI);
    let j = use_jpeg.unwrap_or(true);
    pdf_engine::render_pdf_pages_pdfium(pdf_path, d, j)
}

pub fn check_winrt_pdf() -> bool {
    pdf_engine::check_winrt_pdf_available()
}

pub fn check_pdfium_available() -> bool {
    crate::pdfium_print::find_pdfium_dll().is_some()
}

pub fn check_sumatrapdf_available() -> bool {
    pdf_engine::find_sumatrapdf().is_some()
}

pub fn check_ocr_available() -> bool {
    pdf_engine::check_ocr_available()
}

#[cfg(feature = "ocr")]
pub fn ocr_image(
    data_url: &str,
    file_path: Option<&str>,
    ocr_precision: Option<&str>,
) -> Result<OcrResult, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    pdf_engine::ocr_image(data_url, file_path, ocr_precision)
}

#[cfg(feature = "ocr")]
pub fn ocr_pdf_page(
    pdf_path: &str,
    page_index: u32,
    dpi: Option<u32>,
    ocr_precision: Option<&str>,
) -> Result<OcrResult, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    pdf_engine::ocr_pdf_page(pdf_path, page_index, dpi, ocr_precision)
}

#[cfg(feature = "ocr")]
pub fn render_and_ocr_pdf(
    pdf_path: &str,
    dpi: Option<u32>,
    ocr_precision: Option<&str>,
) -> Result<Vec<RenderedOcrPage>, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    pdf_engine::render_and_ocr_pdf(
        pdf_path,
        dpi.unwrap_or(pdf_engine::RENDER_DPI),
        ocr_precision,
    )
}

pub fn extract_pdf_text(pdf_path: &str, page_idx: u32) -> Result<PdfTextResult, String> {
    pdf_engine::extract_pdf_text(pdf_path, page_idx).map_err(|e| e.to_string())
}

pub fn extract_pdf_texts(
    pdf_path: &str,
    page_indices: &[u32],
) -> Result<HashMap<u32, PdfTextResult>, String> {
    pdf_engine::extract_pdf_texts(pdf_path, page_indices).map_err(|e| e.to_string())
}

pub fn check_path_exists(path: &str) -> serde_json::Value {
    let p = Path::new(path);
    serde_json::json!({
        "exists": p.exists(),
        "isDir": p.is_dir(),
        "isFile": p.is_file(),
        "path": path
    })
}

pub fn copy_file(src_path: &str, dest_path: &str) -> Result<serde_json::Value, String> {
    let src = Path::new(src_path);
    if !src.exists() {
        return Err(format!("Failed to copy file: 源文件不存在: {}", src_path));
    }
    let dest = Path::new(dest_path);
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!("Failed to copy file: 无法创建目标目录 '{}': {}", parent.display(), e)
            })?;
        }
    }
    let size = std::fs::copy(src, dest)
        .map_err(|e| format!("Failed to copy file: {} → {}: {}", src_path, dest_path, e))?;
    Ok(serde_json::json!({
        "success": true,
        "srcPath": src_path,
        "destPath": dest_path,
        "size": size
    }))
}

pub fn rename_file(src_path: &str, dest_path: &str) -> Result<serde_json::Value, String> {
    let src = Path::new(src_path);
    if !src.exists() {
        return Err(format!("源文件不存在: {}", src_path));
    }
    let dest = Path::new(dest_path);
    if dest.exists() {
        return Err(format!("目标文件已存在: {}", dest_path));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建目标目录 '{}': {}", parent.display(), e))?;
        }
    }

    // Windows: ERROR_NOT_SAME_DEVICE = 17; Linux/Unix: EXDEV = 18 (17 is EEXIST on Linux!)
    #[cfg(target_os = "windows")]
    const EXDEV_CODE: i32 = 17;
    #[cfg(unix)]
    const EXDEV_CODE: i32 = 18;
    #[cfg(not(any(target_os = "windows", unix)))]
    const EXDEV_CODE: i32 = 18;

    match std::fs::rename(src, dest) {
        Ok(()) => Ok(serde_json::json!({
            "success": true,
            "srcPath": src_path,
            "destPath": dest_path
        })),
        Err(e) => {
            if e.raw_os_error() == Some(EXDEV_CODE) {
                let size = std::fs::copy(src, dest)
                    .map_err(|e2| format!("跨分区复制失败 {} → {}: {}", src_path, dest_path, e2))?;
                std::fs::remove_file(src)
                    .map_err(|e2| format!("删除源文件失败 {}: {}", src_path, e2))?;
                return Ok(serde_json::json!({
                    "success": true,
                    "srcPath": src_path,
                    "destPath": dest_path,
                    "size": size,
                    "fallback": "copy_delete"
                }));
            }
            Err(format!("重命名失败 {} → {}: {}", src_path, dest_path, e))
        }
    }
}

pub fn write_text_file(path: &str, content: &str) -> Result<serde_json::Value, String> {
    let dest = Path::new(path);
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建目录 '{}': {}", parent.display(), e))?;
        }
    }
    std::fs::write(dest, content).map_err(|e| format!("写入文件失败: {}", e))?;
    Ok(serde_json::json!({ "success": true, "path": path }))
}

pub fn read_text_file(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("读取文件失败: {}", e))
}

pub fn get_downloads_dir() -> Result<String, String> {
    if let Some(dir) = dirs::download_dir() {
        if dir.exists() {
            return Ok(dir.to_string_lossy().to_string());
        }
    }
    if let Some(home) = dirs::home_dir() {
        for sub in ["下载", "Downloads"] {
            let cand = home.join(sub);
            if cand.exists() {
                return Ok(cand.to_string_lossy().to_string());
            }
        }
        return Ok(home.to_string_lossy().to_string());
    }
    Err("无法获取下载目录".to_string())
}

pub fn get_temp_dir() -> Result<String, String> {
    let temp = std::env::temp_dir();
    let _ = std::fs::create_dir_all(&temp);
    Ok(temp.to_string_lossy().to_string())
}

pub fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn get_config(standalone: bool) -> serde_json::Value {
    #[cfg(unix)]
    let os_pretty = crate::linux_print::detect_os_pretty_name();
    #[cfg(not(unix))]
    let os_pretty = std::env::consts::OS.to_string();

    #[cfg(unix)]
    let cups_available = crate::linux_print::check_cups_available();
    #[cfg(not(unix))]
    let cups_available = false;

    serde_json::json!({
        "renderDpi": pdf_engine::RENDER_DPI,
        "hasOcr": cfg!(feature = "ocr"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "osName": os_pretty,
        "standalone": standalone,
        "offlineMode": standalone || !cfg!(feature = "online-updater"),
        "cupsAvailable": cups_available,
        "pathSep": std::path::MAIN_SEPARATOR.to_string(),
    })
}

pub fn trim_images_batch(
    data_urls: Vec<String>,
    pad: Option<u32>,
) -> Vec<Option<TrimImageResult>> {
    use base64::Engine;
    use rayon::prelude::*;
    use std::io::Cursor;

    let pad = pad
        .unwrap_or(pdf_engine::TRIM_PAD_DEFAULT)
        .min(pdf_engine::TRIM_PAD_MAX);
    data_urls
        .par_iter()
        .map(|data_url| {
            let img = pdf_engine::decode_base64_image(data_url).ok()?;
            let (trimmed, trim_box) =
                pdf_engine::trim_white_edges(&img, pdf_engine::WHITE_THRESHOLD, pad);
            let mut buf = Cursor::new(Vec::new());
            trimmed.write_to(&mut buf, image::ImageFormat::Png).ok()?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
            Some(TrimImageResult {
                data_url: format!("data:image/png;base64,{}", b64),
                trim_box,
            })
        })
        .collect()
}

pub fn enhance_image(file_path: &str) -> Result<String, String> {
    pdf_engine::enhance_image(file_path)
}

pub fn audit_clarity(request: &LayoutRenderRequest) -> Vec<ClarityInfo> {
    pdf_engine::audit_clarity(request)
}

pub fn open_file(path: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        return windows_shell_execute("open", path);
    }
    #[cfg(unix)]
    {
        return crate::linux_print::open_with_system(path);
    }
    #[allow(unreachable_code)]
    Ok(())
}

pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        return windows_shell_execute("open", url);
    }
    #[cfg(unix)]
    {
        return crate::linux_print::open_with_system(url);
    }
    #[allow(unreachable_code)]
    Ok(())
}

/// 生成排版 PDF，并按参数可选打印/打开
pub fn generate_pdf_from_layout(
    request: &LayoutRenderRequest,
    output_path: &str,
    direct_print: Option<bool>,
    printer_name: Option<String>,
    print_after: Option<bool>,
    progress_cb: Option<ProgressFn>,
) -> Result<PdfResult, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }

    let output = PathBuf::from(output_path);
    let font_warning = pdf_engine::generate_pdf_from_layout(request, &output, progress_cb)
        .map_err(|e| format!("PDF生成失败: {}", e))?;

    let should_print = print_after.unwrap_or(true);
    let is_direct = direct_print.unwrap_or(false);

    if !should_print {
        return Ok(PdfResult {
            success: true,
            message: "PDF已生成".to_string(),
            pdf_path: Some(output.to_string_lossy().to_string()),
            warnings: font_warning,
        });
    }

    if is_direct {
        #[cfg(target_os = "windows")]
        {
            let resolved_printer = match &printer_name {
                Some(name) if !name.is_empty() => name.clone(),
                _ => pdf_engine::get_default_printer_name()
                    .ok_or("未找到默认打印机".to_string())?,
            };
            if let Some(sumatra) = pdf_engine::find_sumatrapdf() {
                let settings_str = pdf_engine::build_sumatra_print_settings(
                    request.settings.copies,
                    request.settings.duplex,
                    &request.settings.color_mode,
                    &request.settings.fit_mode,
                    Some(request.settings.paper_w),
                    Some(request.settings.paper_h),
                );
                pdf_engine::print_with_sumatrapdf(
                    &sumatra.path,
                    &output,
                    &resolved_printer,
                    &settings_str,
                )?;
                return Ok(PdfResult {
                    success: true,
                    message: format!("已发送到打印机「{}」", resolved_printer),
                    pdf_path: Some(output.to_string_lossy().to_string()),
                    warnings: font_warning,
                });
            }
            let printed = windows_shell_execute_print(&output, printer_name.as_deref())?;
            let msg = if !printed {
                "PDF阅读器不支持静默打印，已打开PDF，请手动打印".to_string()
            } else if let Some(name) = printer_name {
                format!("已发送到打印机「{}」", name)
            } else {
                "已发送到默认打印机".to_string()
            };
            return Ok(PdfResult {
                success: true,
                message: msg,
                pdf_path: Some(output.to_string_lossy().to_string()),
                warnings: font_warning,
            });
        }

        #[cfg(unix)]
        {
            let mut res = crate::linux_print::cups_print_pdf(
                &output,
                printer_name.as_deref(),
                request.settings.copies,
                request.settings.duplex,
                request.settings.collate.unwrap_or(false),
                &request.settings.color_mode,
                request.settings.paper_w,
                request.settings.paper_h,
            )?;
            if res.warnings.is_none() {
                res.warnings = font_warning;
            }
            return Ok(res);
        }
    }

    // 非静默模式：用系统默认 PDF 阅读器打开
    open_file(&output.to_string_lossy())?;
    Ok(PdfResult {
        success: true,
        message: "已打开PDF，请在阅读器中打印".to_string(),
        pdf_path: Some(output.to_string_lossy().to_string()),
        warnings: font_warning,
    })
}

/// 打印或打开已有 PDF 文件（缓存复用路径）
pub fn print_pdf_file(
    pdf_path: &str,
    direct_print: Option<bool>,
    printer_name: Option<String>,
) -> Result<PdfResult, String> {
    let output = Path::new(pdf_path);
    if !output.exists() {
        return Err("PDF文件不存在".to_string());
    }

    let is_direct = direct_print.unwrap_or(false);

    #[cfg(target_os = "windows")]
    {
        if is_direct {
            let printed = windows_shell_execute_print(output, printer_name.as_deref())?;
            let msg = if !printed {
                "PDF阅读器不支持静默打印，已打开PDF，请手动打印".to_string()
            } else if let Some(name) = printer_name {
                format!("已直接打印 → {}", name)
            } else {
                "已直接打印 → 默认打印机".to_string()
            };
            return Ok(PdfResult {
                success: true,
                message: msg,
                pdf_path: Some(output.to_string_lossy().to_string()),
                warnings: None,
            });
        } else {
            windows_shell_execute("open", &output.to_string_lossy())?;
            return Ok(PdfResult {
                success: true,
                message: "已打开PDF，请在阅读器中选择打印".to_string(),
                pdf_path: Some(output.to_string_lossy().to_string()),
                warnings: None,
            });
        }
    }

    #[cfg(unix)]
    {
        // Linux PDF 阅读器模式：直接用系统 PDF 阅读器打开供用户预览并手动打印
        let _ = (is_direct, printer_name);
        crate::linux_print::open_with_system(&output.to_string_lossy())?;
        return Ok(PdfResult {
            success: true,
            message: "已使用系统 PDF 阅读器打开，请在阅读器中确认打印".to_string(),
            pdf_path: Some(output.to_string_lossy().to_string()),
            warnings: None,
        });
    }

    #[allow(unreachable_code)]
    Ok(PdfResult {
        success: true,
        message: "已处理 PDF".to_string(),
        pdf_path: Some(output.to_string_lossy().to_string()),
        warnings: None,
    })
}

/// 跨平台静默打印已有 PDF：Windows 走 PDFium GDI 矢量直打；Linux 走 CUPS `lp` 原生 PDF 直打
pub fn direct_print_existing_pdf(
    pdf_path: &str,
    printer_name: Option<String>,
    copies: u32,
    duplex: bool,
    collate: bool,
    color_mode: &str,
    paper_w: f32,
    paper_h: f32,
    progress_cb: Option<&dyn Fn(u32, u32)>,
) -> Result<PdfResult, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    let path = Path::new(pdf_path);
    if !path.exists() {
        return Err("PDF文件不存在".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        let resolved_printer = match printer_name {
            Some(name) if !name.is_empty() => name,
            _ => pdf_engine::get_default_printer_name()
                .ok_or("未找到默认打印机，请在系统设置中配置打印机，或在打印设置中手动选择。")?,
        };
        let pdf_bytes = std::fs::read(path).map_err(|e| format!("读取PDF失败: {}", e))?;
        let mut res = crate::pdfium_print::pdfium_vector_print(
            &pdf_bytes,
            &resolved_printer,
            copies,
            duplex,
            collate,
            color_mode,
            paper_w,
            paper_h,
            progress_cb,
        )
        .map_err(|e| format!("PDFium打印失败: {}", e))?;
        res.pdf_path = Some(pdf_path.to_string());
        return Ok(res);
    }

    #[cfg(unix)]
    {
        if let Some(cb) = progress_cb {
            cb(0, 1);
        }
        let res = crate::linux_print::cups_print_pdf(
            path,
            printer_name.as_deref(),
            copies,
            duplex,
            collate,
            color_mode,
            paper_w,
            paper_h,
        )?;
        if let Some(cb) = progress_cb {
            cb(1, 1);
        }
        return Ok(res);
    }

    #[allow(unreachable_code)]
    Err("当前系统不支持静默打印".to_string())
}

/// 生成排版 PDF 并立即静默打印（Windows: PDFium GDI；Linux/麒麟: CUPS lp）
pub fn direct_print_layout(
    request: &LayoutRenderRequest,
    printer_name: Option<String>,
    copies: u32,
    duplex: bool,
    collate: bool,
    gen_progress_cb: Option<ProgressFn>,
    print_progress_cb: Option<&dyn Fn(u32, u32)>,
) -> Result<PdfResult, String> {
    if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }

    let temp_dir = std::env::temp_dir().join("ticketchan_print");
    let _ = std::fs::create_dir_all(&temp_dir);
    let output_path = temp_dir.join("print_cache.pdf");

    let font_warning = pdf_engine::generate_pdf_from_layout(request, &output_path, gen_progress_cb)
        .map_err(|e| {
            let _ = std::fs::remove_file(&output_path);
            format!("PDF生成失败: {}", e)
        })?;

    let pdf_path_str = output_path.to_string_lossy().to_string();
    let mut res = direct_print_existing_pdf(
        &pdf_path_str,
        printer_name,
        copies,
        duplex,
        collate,
        &request.settings.color_mode,
        request.settings.paper_w,
        request.settings.paper_h,
        print_progress_cb,
    )?;
    if res.warnings.is_none() {
        res.warnings = font_warning;
    }
    Ok(res)
}

#[cfg(target_os = "windows")]
pub fn windows_shell_execute(verb: &str, file: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let _com = pdf_engine::ComGuard::init();
    unsafe {
        let v: HSTRING = verb.into();
        let f: HSTRING = file.into();
        let ret = ShellExecuteW(
            None,
            &v,
            &f,
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if ret.0 as isize <= 32 {
            return Err(format!("ShellExecute 失败，错误码: {}", ret.0 as isize));
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn windows_shell_execute_print(
    pdf_path: &Path,
    printer_name: Option<&str>,
) -> Result<bool, String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, SW_SHOWNORMAL};

    let resolved_printer: Option<String> = match printer_name {
        Some(name) => Some(name.to_string()),
        None => pdf_engine::get_default_printer_name(),
    };
    let printer_str = resolved_printer
        .as_deref()
        .ok_or("未找到默认打印机，请在系统设置中配置打印机，或在打印设置中手动选择。")?;

    let _com = pdf_engine::ComGuard::init();
    unsafe {
        let file: HSTRING = pdf_path.to_string_lossy().to_string().into();

        let verb: HSTRING = "printto".into();
        let printer_hstring: HSTRING = printer_str.into();
        let params = PCWSTR::from_raw(printer_hstring.as_ptr());

        let ret = ShellExecuteW(None, &verb, &file, params, PCWSTR::null(), SW_HIDE);
        if ret.0 as isize > 32 {
            return Ok(true);
        }

        let verb: HSTRING = "print".into();
        let ret = ShellExecuteW(None, &verb, &file, PCWSTR::null(), PCWSTR::null(), SW_SHOW);
        if ret.0 as isize > 32 {
            return Ok(true);
        }

        let verb: HSTRING = "open".into();
        let ret = ShellExecuteW(
            None,
            &verb,
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if ret.0 as isize > 32 {
            return Ok(false);
        }

        Err(format!("打印失败，错误码: {}", ret.0 as isize))
    }
}
