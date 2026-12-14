pub mod core_commands;
pub mod diagnostics;
#[cfg(unix)]
pub mod linux_print;
#[cfg(unix)]
pub mod linux_webview;
pub mod pdf_engine;
pub mod pdfium_print;
#[cfg(feature = "standalone")]
pub mod standalone_server;
#[cfg(all(feature = "tauri-app", feature = "online-updater"))]
mod updater;

#[cfg(feature = "tauri-app")]
pub use tauri_app::run;
#[cfg(all(feature = "tauri-app", feature = "online-updater"))]
pub(crate) use tauri_app::build_http_agent;

#[cfg(feature = "tauri-app")]
mod tauri_app {
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use tauri::{command, Emitter};

    use crate::core_commands;
    use crate::diagnostics;
    use crate::pdf_engine::{
        self, FileData, LayoutRenderRequest, PdfTextResult, PrinterInfo, RenderedPage,
    };
    #[cfg(feature = "ocr")]
    use crate::pdf_engine::{OcrResult, RenderedOcrPage};
    #[cfg(feature = "online-updater")]
    use crate::updater;

    static DOWNLOAD_CANCELLED: AtomicBool = AtomicBool::new(false);

    #[cfg(target_os = "windows")]
    fn check_windows_version() -> Result<(), String> {
        use windows::core::*;
        use windows::Win32::System::Registry::*;

        unsafe {
            let mut hkey = HKEY::default();
            let result = RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                0,
                KEY_READ,
                &mut hkey,
            );

            if result.is_ok() {
                let mut build_number = [0u16; 256];
                let mut build_number_size = (build_number.len() * 2) as u32;

                let result = RegQueryValueExW(
                    hkey,
                    w!("CurrentBuildNumber"),
                    None,
                    None,
                    Some(build_number.as_mut_ptr() as *mut u8),
                    Some(&mut build_number_size),
                );

                let _ = RegCloseKey(hkey);

                if result.is_ok() {
                    let build_str =
                        String::from_utf16_lossy(&build_number[..(build_number_size as usize / 2)]);
                    let build_str = build_str.trim_end_matches('\0');

                    if let Ok(build) = build_str.parse::<u32>() {
                        if build < 17134 {
                            return Err(format!(
                                "您的系统版本不支持本应用。\n\n当前系统：Windows (Build {})\n\n需要：Windows 10 1803 (Build 17134) 或 Windows 11",
                                build
                            ));
                        }
                        return Ok(());
                    }
                }
            }

            Ok(())
        }
    }

    #[cfg(target_os = "windows")]
    fn show_error_dialog(message: &str) {
        use windows::core::*;
        use windows::Win32::UI::WindowsAndMessaging::*;

        unsafe {
            let _ = MessageBoxW(
                None,
                &HSTRING::from(message),
                &HSTRING::from("发票酱 - 系统不兼容"),
                MB_ICONERROR | MB_OK,
            );
        }
    }

    #[command]
    async fn open_invoice_files(paths: Vec<String>) -> Result<Vec<FileData>, String> {
        tauri::async_runtime::spawn_blocking(move || core_commands::open_invoice_files(paths))
            .await
            .map_err(|e| format!("文件读取任务失败: {}", e))?
    }

    #[command]
    fn parse_ofd(ofd_path: String) -> Result<invoice_engine::OfdResult, String> {
        core_commands::parse_ofd(&ofd_path)
    }

    #[command]
    async fn parse_xml_invoice(xml_path: String) -> Result<invoice_engine::XmlInvoiceInfo, String> {
        tauri::async_runtime::spawn_blocking(move || core_commands::parse_xml_invoice(&xml_path))
            .await
            .map_err(|e| format!("XML 解析任务失败: {}", e))?
    }

    #[command]
    fn open_ofd_images(ofd_path: String) -> Result<Vec<FileData>, String> {
        core_commands::open_ofd_images(&ofd_path)
    }

    #[command]
    fn get_printers() -> Result<Vec<PrinterInfo>, String> {
        core_commands::get_printers()
    }

    #[command]
    async fn render_pdf_pages(
        pdf_path: String,
        dpi: Option<u32>,
        use_jpeg: Option<bool>,
    ) -> Result<Vec<RenderedPage>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::render_pdf_pages(&pdf_path, dpi, use_jpeg)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    #[command]
    async fn render_pdf_pages_pdfium(
        pdf_path: String,
        dpi: Option<u32>,
        use_jpeg: Option<bool>,
    ) -> Result<Vec<RenderedPage>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::render_pdf_pages_pdfium(&pdf_path, dpi, use_jpeg)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    #[command]
    fn check_winrt_pdf() -> bool {
        core_commands::check_winrt_pdf()
    }

    #[cfg(feature = "ocr")]
    #[command]
    fn render_and_ocr_pdf(
        pdf_path: String,
        dpi: Option<u32>,
        ocr_precision: Option<String>,
    ) -> Result<Vec<RenderedOcrPage>, String> {
        core_commands::render_and_ocr_pdf(&pdf_path, dpi, ocr_precision.as_deref())
    }

    #[command]
    fn open_file(path: String) -> Result<(), String> {
        core_commands::open_file(&path)
    }

    #[command]
    fn check_path_exists(path: String) -> Result<serde_json::Value, String> {
        Ok(core_commands::check_path_exists(&path))
    }

    #[command]
    fn copy_file(src_path: String, dest_path: String) -> Result<serde_json::Value, String> {
        core_commands::copy_file(&src_path, &dest_path)
    }

    #[command]
    async fn rename_file(src_path: String, dest_path: String) -> Result<serde_json::Value, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::rename_file(&src_path, &dest_path)
        })
        .await
        .map_err(|e| format!("任务执行失败: {}", e))?
    }

    #[command]
    async fn write_text_file(
        path: String,
        content: String,
    ) -> Result<serde_json::Value, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::write_text_file(&path, &content)
        })
        .await
        .map_err(|e| format!("任务执行失败: {}", e))?
    }

    #[command]
    async fn read_text_file(path: String) -> Result<String, String> {
        tauri::async_runtime::spawn_blocking(move || core_commands::read_text_file(&path))
            .await
            .map_err(|e| format!("任务执行失败: {}", e))?
    }

    #[command]
    fn open_url(url: String) -> Result<(), String> {
        core_commands::open_url(&url)
    }

    #[cfg(feature = "ocr")]
    #[command]
    async fn ocr_image(
        data_url: String,
        file_path: Option<String>,
        ocr_precision: Option<String>,
    ) -> Result<OcrResult, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::ocr_image(&data_url, file_path.as_deref(), ocr_precision.as_deref())
        })
        .await
        .map_err(|e| format!("OCR任务失败: {}", e))?
    }

    #[cfg(feature = "ocr")]
    #[command]
    async fn ocr_pdf_page(
        pdf_path: String,
        page_index: u32,
        dpi: Option<u32>,
        ocr_precision: Option<String>,
    ) -> Result<OcrResult, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::ocr_pdf_page(&pdf_path, page_index, dpi, ocr_precision.as_deref())
        })
        .await
        .map_err(|e| format!("OCR任务失败: {}", e))?
    }

    #[command]
    fn check_ocr_available() -> bool {
        core_commands::check_ocr_available()
    }

    #[command]
    async fn extract_pdf_text(pdf_path: String, page_idx: u32) -> Result<PdfTextResult, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::extract_pdf_text(&pdf_path, page_idx)
        })
        .await
        .map_err(|e| format!("PDF文字提取任务失败: {}", e))?
    }

    #[command]
    async fn extract_pdf_texts(
        pdf_path: String,
        page_indices: Vec<u32>,
    ) -> Result<std::collections::HashMap<u32, PdfTextResult>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::extract_pdf_texts(&pdf_path, &page_indices)
        })
        .await
        .map_err(|e| format!("PDF文字提取任务失败: {}", e))?
    }

    #[command]
    fn get_downloads_dir() -> Result<String, String> {
        core_commands::get_downloads_dir()
    }

    #[command]
    fn get_app_version() -> String {
        core_commands::get_app_version()
    }

    #[command]
    fn get_config() -> Result<serde_json::Value, String> {
        Ok(core_commands::get_config(false))
    }

    #[command]
    fn get_temp_dir() -> Result<String, String> {
        core_commands::get_temp_dir()
    }

    #[command]
    fn show_window(app: tauri::AppHandle) {
        use tauri::Manager;
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
        }
    }

    #[command]
    async fn trim_images_batch(
        data_urls: Vec<String>,
        pad: Option<u32>,
    ) -> Result<Vec<Option<core_commands::TrimImageResult>>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            Ok::<_, String>(core_commands::trim_images_batch(data_urls, pad))
        })
        .await
        .map_err(|e| format!("批量裁剪任务失败: {}", e))?
    }

    #[command]
    async fn enhance_image(file_path: String) -> Result<String, String> {
        tauri::async_runtime::spawn_blocking(move || core_commands::enhance_image(&file_path))
            .await
            .map_err(|e| format!("图片增强任务失败: {}", e))?
    }

    #[command]
    async fn audit_clarity(
        request: LayoutRenderRequest,
    ) -> Result<Vec<pdf_engine::ClarityInfo>, String> {
        tauri::async_runtime::spawn_blocking(move || Ok(core_commands::audit_clarity(&request)))
            .await
            .map_err(|e| format!("清晰度体检任务失败: {}", e))?
    }

    #[command]
    async fn generate_pdf_from_layout(
        app: tauri::AppHandle,
        request: LayoutRenderRequest,
        output_path: String,
        direct_print: Option<bool>,
        printer_name: Option<String>,
        print_after: Option<bool>,
    ) -> Result<pdf_engine::PdfResult, String> {
        let app_handle = app.clone();
        let progress_cb: pdf_engine::ProgressFn = Box::new(move |phase, current, total| {
            let _ = app_handle.emit(
                "pdf-progress",
                serde_json::json!({
                    "phase": phase,
                    "current": current,
                    "total": total,
                }),
            );
        });

        tauri::async_runtime::spawn_blocking(move || {
            core_commands::generate_pdf_from_layout(
                &request,
                &output_path,
                direct_print,
                printer_name,
                print_after,
                Some(progress_cb),
            )
        })
        .await
        .map_err(|e| format!("PDF生成任务失败: {}", e))?
    }

    #[command]
    fn print_pdf_file(
        pdf_path: String,
        direct_print: Option<bool>,
        printer_name: Option<String>,
    ) -> Result<pdf_engine::PdfResult, String> {
        core_commands::print_pdf_file(&pdf_path, direct_print, printer_name)
    }

    #[command]
    fn check_sumatrapdf_available() -> bool {
        core_commands::check_sumatrapdf_available()
    }

    #[command]
    fn check_pdfium_available() -> bool {
        core_commands::check_pdfium_available()
    }

    #[command]
    fn cancel_download() {
        DOWNLOAD_CANCELLED.store(true, AtomicOrdering::SeqCst);
    }

    #[command]
    async fn pdfium_vector_print(
        app: tauri::AppHandle,
        request: LayoutRenderRequest,
        printer_name: Option<String>,
        copies: u32,
        duplex: bool,
        collate: Option<bool>,
    ) -> Result<pdf_engine::PdfResult, String> {
        let app_gen = app.clone();
        let app_print = app.clone();
        let gen_cb: pdf_engine::ProgressFn = Box::new(move |phase, current, total| {
            let _ = app_gen.emit(
                "pdf-progress",
                serde_json::json!({ "phase": phase, "current": current, "total": total }),
            );
        });
        let print_cb = move |current: u32, total: u32| {
            let _ = app_print.emit(
                "pdf-progress",
                serde_json::json!({ "phase": "print", "current": current, "total": total }),
            );
        };
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::direct_print_layout(
                &request,
                printer_name,
                copies,
                duplex,
                collate.unwrap_or(false),
                Some(gen_cb),
                Some(&print_cb),
            )
        })
        .await
        .map_err(|e| format!("打印任务失败: {}", e))?
    }

    #[command]
    async fn pdfium_print_pdf(
        app: tauri::AppHandle,
        pdf_path: String,
        printer_name: Option<String>,
        copies: u32,
        duplex: bool,
        collate: Option<bool>,
        color_mode: String,
        paper_w: f32,
        paper_h: f32,
    ) -> Result<pdf_engine::PdfResult, String> {
        let app_print = app.clone();
        let print_cb = move |current: u32, total: u32| {
            let _ = app_print.emit(
                "pdf-progress",
                serde_json::json!({ "phase": "print", "current": current, "total": total }),
            );
        };
        tauri::async_runtime::spawn_blocking(move || {
            core_commands::direct_print_existing_pdf(
                &pdf_path,
                printer_name,
                copies,
                duplex,
                collate.unwrap_or(false),
                &color_mode,
                paper_w,
                paper_h,
                Some(&print_cb),
            )
        })
        .await
        .map_err(|e| format!("打印任务失败: {}", e))?
    }

    #[command]
    fn sumatrapdf_print(
        pdf_path: String,
        printer_name: Option<String>,
        copies: Option<u32>,
        duplex: Option<bool>,
        color_mode: Option<String>,
        fit_mode: Option<String>,
        paper_w: Option<f32>,
        paper_h: Option<f32>,
    ) -> Result<pdf_engine::PdfResult, String> {
        #[cfg(target_os = "windows")]
        {
            let output = std::path::Path::new(&pdf_path);
            if !output.exists() {
                return Err("PDF文件不存在".to_string());
            }
            let sumatra = pdf_engine::find_sumatrapdf()
                .ok_or("未检测到 SumatraPDF。请安装 SumatraPDF 或切换到「PDF阅读器」模式。".to_string())?;
            let resolved_printer = match printer_name {
                Some(name) if !name.is_empty() => name,
                _ => pdf_engine::get_default_printer_name().ok_or("未找到默认打印机".to_string())?,
            };
            let settings_str = pdf_engine::build_sumatra_print_settings(
                copies.unwrap_or(1),
                duplex.unwrap_or(false),
                &color_mode.unwrap_or_default(),
                &fit_mode.unwrap_or_default(),
                paper_w,
                paper_h,
            );
            pdf_engine::print_with_sumatrapdf(&sumatra.path, output, &resolved_printer, &settings_str)?;
            return Ok(pdf_engine::PdfResult {
                success: true,
                message: format!("已发送到打印机「{}」", resolved_printer),
                pdf_path: Some(pdf_path),
                warnings: None,
            });
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = fit_mode;
            core_commands::direct_print_existing_pdf(
                &pdf_path,
                printer_name,
                copies.unwrap_or(1),
                duplex.unwrap_or(false),
                false,
                &color_mode.unwrap_or_else(|| "color".to_string()),
                paper_w.unwrap_or(210.0),
                paper_h.unwrap_or(297.0),
                None,
            )
        }
    }

    // =====================================================
    // Online Updater & Tool Downloads (gated by online-updater feature)
    // =====================================================

    #[cfg(feature = "online-updater")]
    pub(crate) fn build_http_agent(timeout: std::time::Duration) -> Result<ureq::Agent, String> {
        let tls = ureq::native_tls::TlsConnector::new()
            .map_err(|e| format!("初始化 TLS 失败: {}", e))?;
        Ok(ureq::AgentBuilder::new()
            .timeout(timeout)
            .tls_connector(std::sync::Arc::new(tls))
            .build())
    }

    #[derive(serde::Serialize)]
    struct UpdateAsset {
        name: String,
        download_url: String,
        size: u64,
        digest: Option<String>,
    }

    #[derive(serde::Serialize)]
    struct UpdateInfo {
        has_update: bool,
        current_version: String,
        latest_version: String,
        release_notes: String,
        release_url: String,
        published_at: String,
        assets: Vec<UpdateAsset>,
        channel: String,
        is_prerelease: bool,
    }

    #[cfg(feature = "online-updater")]
    fn split_version(v: &str) -> (Vec<u64>, Option<Vec<String>>) {
        let s = v.trim().trim_start_matches(|c| c == 'v' || c == 'V');
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let nums = core.split('.').filter_map(|x| x.parse::<u64>().ok()).collect();
        let ids = pre.map(|p| p.split('.').map(|x| x.to_string()).collect::<Vec<_>>());
        (nums, ids)
    }

    #[cfg(feature = "online-updater")]
    fn cmp_prerelease(a: &Option<Vec<String>>, b: &Option<Vec<String>>) -> i32 {
        match (a, b) {
            (None, None) => 0,
            (None, Some(_)) => 1,
            (Some(_), None) => -1,
            (Some(x), Some(y)) => {
                for (xi, yi) in x.iter().zip(y.iter()) {
                    let nx = xi.parse::<u64>().ok();
                    let ny = yi.parse::<u64>().ok();
                    let ord = match (nx, ny) {
                        (Some(va), Some(vb)) => va.cmp(&vb),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => xi.cmp(yi),
                    };
                    if ord != std::cmp::Ordering::Equal {
                        return if ord == std::cmp::Ordering::Less { -1 } else { 1 };
                    }
                }
                if x.len() != y.len() {
                    return if x.len() < y.len() { -1 } else { 1 };
                }
                0
            }
        }
    }

    #[cfg(feature = "online-updater")]
    fn compare_versions(a: &str, b: &str) -> i32 {
        let (pa, pre_a) = split_version(a);
        let (pb, pre_b) = split_version(b);
        let n = std::cmp::max(pa.len(), pb.len());
        for i in 0..n {
            let va = *pa.get(i).unwrap_or(&0);
            let vb = *pb.get(i).unwrap_or(&0);
            if va < vb { return -1; }
            if va > vb { return 1; }
        }
        cmp_prerelease(&pre_a, &pre_b)
    }

    #[cfg(feature = "online-updater")]
    struct ReleaseEntry {
        tag: String,
        notes: String,
        url: String,
        published_at: String,
        assets: Vec<UpdateAsset>,
        prerelease: bool,
    }

    #[cfg(feature = "online-updater")]
    fn parse_release(json: &serde_json::Value) -> ReleaseEntry {
        let mut assets = Vec::new();
        if let Some(arr) = json["assets"].as_array() {
            for a in arr {
                assets.push(UpdateAsset {
                    name: a["name"].as_str().unwrap_or("").to_string(),
                    download_url: a["browser_download_url"].as_str().unwrap_or("").to_string(),
                    size: a["size"].as_u64().unwrap_or(0),
                    digest: a["digest"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string()),
                });
            }
        }
        ReleaseEntry {
            tag: json["tag_name"].as_str().unwrap_or("").to_string(),
            notes: json["body"].as_str().unwrap_or("").to_string(),
            url: json["html_url"].as_str().unwrap_or("").to_string(),
            published_at: json["published_at"].as_str().unwrap_or("").to_string(),
            assets,
            prerelease: json["prerelease"].as_bool().unwrap_or(false),
        }
    }

    #[cfg(feature = "online-updater")]
    fn fetch_releases_json(
        agent: &ureq::Agent,
        urls: &[String],
    ) -> Result<(serde_json::Value, bool), String> {
        let mut last_err = String::new();
        for (idx, url) in urls.iter().enumerate() {
            match agent
                .get(url)
                .set("User-Agent", "ticketchan-updater")
                .set("Accept", "application/vnd.github+json")
                .call()
            {
                Ok(resp) => match resp.into_string() {
                    Ok(text) => match serde_json::from_str(&text) {
                        Ok(v) => return Ok((v, idx > 0)),
                        Err(e) => last_err = format!("解析响应失败: {}", e),
                    },
                    Err(e) => last_err = format!("读取响应失败: {}", e),
                },
                Err(ureq::Error::Status(code, _)) => last_err = format!("API返回状态: {}", code),
                Err(e) => last_err = format!("请求失败: {}", e),
            }
        }
        Err(format!("GitHub更新检查失败: {}", last_err))
    }

    #[cfg(feature = "online-updater")]
    #[command]
    async fn check_for_updates(channel: Option<String>) -> Result<UpdateInfo, String> {
        let current = env!("CARGO_PKG_VERSION").to_string();
        tauri::async_runtime::spawn_blocking(move || -> Result<UpdateInfo, String> {
            let agent = build_http_agent(std::time::Duration::from_secs(15))?;
            let is_beta_channel = match channel.as_deref() {
                Some("beta") => true,
                Some("stable") => false,
                _ => current.contains('-'),
            };
            let path = if is_beta_channel {
                "/releases?per_page=20"
            } else {
                "/releases/latest"
            };
            let urls = [
                format!("https://api.github.com/repos/erma0/fapiao-print{}", path),
                format!("https://gh-proxy.com/https://api.github.com/repos/erma0/fapiao-print{}", path),
            ];
            let (json, via_proxy) = fetch_releases_json(&agent, &urls)?;
            let mut entries: Vec<ReleaseEntry> = if let Some(arr) = json.as_array() {
                arr.iter()
                    .filter(|r| !r.get("draft").and_then(|v| v.as_bool()).unwrap_or(false))
                    .map(parse_release)
                    .collect()
            } else {
                vec![parse_release(&json)]
            };
            if via_proxy {
                for e in entries.iter_mut() {
                    for a in e.assets.iter_mut() {
                        if a.download_url.starts_with("https://github.com/") {
                            a.download_url = format!("https://gh-proxy.com/{}", a.download_url);
                        }
                    }
                }
            }
            let mut best: Option<(String, ReleaseEntry)> = None;
            for e in entries {
                let ver = e.tag.trim_start_matches(|c| c == 'v' || c == 'V').to_string();
                if ver.is_empty() || compare_versions(&current, &ver) >= 0 {
                    continue;
                }
                let better = match &best {
                    Some((bv, _)) => compare_versions(&ver, bv) > 0,
                    None => true,
                };
                if better { best = Some((ver, e)); }
            }
            let channel = if is_beta_channel { "beta" } else { "stable" }.to_string();
            Ok(match best {
                Some((ver, e)) => UpdateInfo {
                    has_update: true,
                    current_version: current,
                    latest_version: ver,
                    release_notes: e.notes,
                    release_url: e.url,
                    published_at: e.published_at,
                    assets: e.assets,
                    channel,
                    is_prerelease: e.prerelease,
                },
                None => UpdateInfo {
                    has_update: false,
                    current_version: current.clone(),
                    latest_version: current,
                    release_notes: String::new(),
                    release_url: String::new(),
                    published_at: String::new(),
                    assets: Vec::new(),
                    channel,
                    is_prerelease: false,
                },
            })
        })
        .await
        .map_err(|e| format!("更新检查任务失败: {}", e))?
    }

    #[cfg(not(feature = "online-updater"))]
    #[command]
    async fn check_for_updates(_channel: Option<String>) -> Result<UpdateInfo, String> {
        let current = env!("CARGO_PKG_VERSION").to_string();
        Ok(UpdateInfo {
            has_update: false,
            current_version: current.clone(),
            latest_version: current,
            release_notes: String::new(),
            release_url: String::new(),
            published_at: String::new(),
            assets: Vec::new(),
            channel: "stable".to_string(),
            is_prerelease: false,
        })
    }

    #[cfg(all(target_os = "windows", feature = "online-updater"))]
    #[command]
    async fn download_pdfium_dll(app: tauri::AppHandle) -> Result<pdf_engine::PdfResult, String> {
        DOWNLOAD_CANCELLED.store(false, AtomicOrdering::SeqCst);
        let exe_dir = std::env::current_exe()
            .map_err(|e| format!("无法获取应用路径: {}", e))?
            .parent()
            .ok_or("无法获取应用目录")?
            .to_path_buf();
        let tools_dir = exe_dir.join("tools");
        std::fs::create_dir_all(&tools_dir)
            .map_err(|e| format!("创建 tools 目录失败: {}", e))?;
        let dest = tools_dir.join("pdfium.dll");
        if dest.exists() {
            return Ok(pdf_engine::PdfResult {
                success: true,
                message: "pdfium.dll 已存在".to_string(),
                pdf_path: Some(dest.to_string_lossy().to_string()),
                warnings: None,
            });
        }
        let dll_url = "https://gh-proxy.com/https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/7834/pdfium-win-x64.tgz";
        let tgz_path = tools_dir.join("pdfium-win-x64.tgz");
        tauri::async_runtime::spawn_blocking(move || -> Result<pdf_engine::PdfResult, String> {
            use std::io::{Read, Write};
            let agent = build_http_agent(std::time::Duration::from_secs(120))?;
            let resp = match agent.get(dll_url).call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => {
                    std::fs::remove_file(&tgz_path).ok();
                    return Err(format!("下载失败，HTTP 状态: {}", code));
                }
                Err(e) => {
                    std::fs::remove_file(&tgz_path).ok();
                    return Err(format!("下载失败: {}", e));
                }
            };
            let total_size = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let mut file = std::fs::File::create(&tgz_path).map_err(|e| format!("创建临时文件失败: {}", e))?;
            let mut reader = resp.into_reader();
            let mut buf = [0u8; 64 * 1024];
            let mut downloaded: u64 = 0;
            loop {
                let n = reader.read(&mut buf).map_err(|e| format!("下载出错: {}", e))?;
                if n == 0 { break; }
                if DOWNLOAD_CANCELLED.load(AtomicOrdering::SeqCst) {
                    drop(file);
                    drop(reader);
                    std::fs::remove_file(&tgz_path).ok();
                    return Err("下载已取消".to_string());
                }
                file.write_all(&buf[..n]).map_err(|e| format!("写入文件失败: {}", e))?;
                downloaded += n as u64;
                let _ = app.emit("pdfium-download-progress", serde_json::json!({
                    "current": downloaded,
                    "total": total_size,
                    "percent": if total_size > 0 { (downloaded as f64 / total_size as f64) * 100.0 } else { 0.0 }
                }));
            }
            drop(file);
            drop(reader);
            let tgz_file = std::fs::File::open(&tgz_path).map_err(|e| format!("打开 tgz 失败: {}", e))?;
            let gz_decoder = flate2::read::GzDecoder::new(tgz_file);
            let mut archive = tar::Archive::new(gz_decoder);
            let mut found_dll = false;
            for entry_result in archive.entries().map_err(|e| format!("解析 tgz 失败: {}", e))? {
                let mut entry = entry_result.map_err(|e| format!("读取 tgz 条目失败: {}", e))?;
                let path = entry.path().map_err(|e| format!("获取路径失败: {}", e))?;
                let file_name = path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                if file_name.eq_ignore_ascii_case("pdfium.dll") {
                    let mut out_file = std::fs::File::create(&dest).map_err(|e| format!("创建 pdfium.dll 失败: {}", e))?;
                    std::io::copy(&mut entry, &mut out_file).map_err(|e| format!("解压失败: {}", e))?;
                    found_dll = true;
                    break;
                }
            }
            std::fs::remove_file(&tgz_path).ok();
            if !found_dll {
                return Err("tgz 中未找到 pdfium.dll".to_string());
            }
            Ok(pdf_engine::PdfResult {
                success: true,
                message: format!("pdfium.dll 已下载到: {}", dest.display()),
                pdf_path: Some(dest.to_string_lossy().to_string()),
                warnings: None,
            })
        })
        .await
        .map_err(|e| format!("下载任务失败: {}", e))?
    }

    #[cfg(not(all(target_os = "windows", feature = "online-updater")))]
    #[command]
    async fn download_pdfium_dll(_app: tauri::AppHandle) -> Result<pdf_engine::PdfResult, String> {
        Err(format!(
            "当前为离线/非 Windows 模式，请将 {} 放入程序 tools 目录",
            crate::pdfium_print::PDFIUM_LIB_NAME
        ))
    }

    #[cfg(all(target_os = "windows", feature = "online-updater"))]
    #[command]
    async fn download_sumatrapdf(app: tauri::AppHandle) -> Result<pdf_engine::PdfResult, String> {
        DOWNLOAD_CANCELLED.store(false, AtomicOrdering::SeqCst);
        let tools_dir = std::env::current_exe()
            .map_err(|e| format!("无法获取应用路径: {}", e))?
            .parent()
            .ok_or("无法获取应用目录")?
            .join("tools");
        std::fs::create_dir_all(&tools_dir).map_err(|e| format!("创建目录失败: {}", e))?;
        let dest = tools_dir.join("SumatraPDF.exe");
        if dest.exists() {
            return Ok(pdf_engine::PdfResult {
                success: true,
                message: "SumatraPDF 已存在".to_string(),
                pdf_path: Some(dest.to_string_lossy().to_string()),
                warnings: None,
            });
        }
        let zip_url = "https://www.sumatrapdfreader.org/dl/rel/3.6.1/SumatraPDF-3.6.1-64.zip";
        let zip_path = tools_dir.join("SumatraPDF-3.6.1-64.zip");
        tauri::async_runtime::spawn_blocking(move || -> Result<pdf_engine::PdfResult, String> {
            use std::io::{Read, Write};
            let agent = build_http_agent(std::time::Duration::from_secs(120))?;
            let resp = match agent.get(zip_url).call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => {
                    std::fs::remove_file(&zip_path).ok();
                    return Err(format!("下载失败，HTTP 状态: {}", code));
                }
                Err(e) => {
                    std::fs::remove_file(&zip_path).ok();
                    return Err(format!("下载失败: {}", e));
                }
            };
            let total_size = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let mut file = std::fs::File::create(&zip_path).map_err(|e| format!("创建临时文件失败: {}", e))?;
            let mut reader = resp.into_reader();
            let mut buf = [0u8; 64 * 1024];
            let mut downloaded: u64 = 0;
            loop {
                let n = reader.read(&mut buf).map_err(|e| format!("下载出错: {}", e))?;
                if n == 0 { break; }
                if DOWNLOAD_CANCELLED.load(AtomicOrdering::SeqCst) {
                    drop(file);
                    drop(reader);
                    std::fs::remove_file(&zip_path).ok();
                    return Err("下载已取消".to_string());
                }
                file.write_all(&buf[..n]).map_err(|e| format!("写入文件失败: {}", e))?;
                downloaded += n as u64;
                let _ = app.emit("sumatra-download-progress", serde_json::json!({
                    "current": downloaded,
                    "total": total_size,
                    "percent": if total_size > 0 { (downloaded as f64 / total_size as f64) * 100.0 } else { 0.0 }
                }));
            }
            drop(file);
            drop(reader);
            let zip_file = std::fs::File::open(&zip_path).map_err(|e| format!("打开 ZIP 失败: {}", e))?;
            let mut archive = zip::ZipArchive::new(zip_file).map_err(|e| format!("解析 ZIP 失败: {}", e))?;
            let mut found_exe = false;
            for i in 0..archive.len() {
                let mut file = archive.by_index(i).map_err(|e| format!("读取 ZIP 条目失败: {}", e))?;
                let name = file.name().to_string();
                let file_name = std::path::Path::new(&name).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                if !file.is_dir() && file_name.to_lowercase().contains("sumatrapdf") && file_name.to_lowercase().ends_with(".exe") {
                    let mut out_file = std::fs::File::create(&dest).map_err(|e| format!("创建 SumatraPDF.exe 失败: {}", e))?;
                    std::io::copy(&mut file, &mut out_file).map_err(|e| format!("解压失败: {}", e))?;
                    found_exe = true;
                    break;
                }
            }
            std::fs::remove_file(&zip_path).ok();
            if !found_exe {
                return Err("ZIP 中未找到 SumatraPDF.exe".to_string());
            }
            Ok(pdf_engine::PdfResult {
                success: true,
                message: format!("SumatraPDF 已下载到: {}", dest.display()),
                pdf_path: Some(dest.to_string_lossy().to_string()),
                warnings: None,
            })
        })
        .await
        .map_err(|e| format!("下载任务失败: {}", e))?
    }

    #[cfg(not(all(target_os = "windows", feature = "online-updater")))]
    #[command]
    async fn download_sumatrapdf(_app: tauri::AppHandle) -> Result<pdf_engine::PdfResult, String> {
        Err("当前系统使用 CUPS 原生打印，无需 SumatraPDF".to_string())
    }

    #[cfg(not(feature = "online-updater"))]
    #[command]
    async fn download_update(
        _app: tauri::AppHandle,
        _url: String,
        _sha256: String,
        _size: u64,
        _is_zip: bool,
    ) -> Result<String, String> {
        Err("离线模式不支持在线更新".to_string())
    }

    #[cfg(not(feature = "online-updater"))]
    #[command]
    fn apply_update_and_restart(_app: tauri::AppHandle) -> Result<(), String> {
        Err("离线模式不支持在线更新".to_string())
    }

    #[cfg(not(feature = "online-updater"))]
    #[command]
    fn cancel_update_download() {}

    #[cfg(not(feature = "online-updater"))]
    #[command]
    fn check_pending_update() -> Result<String, String> {
        Ok("none".to_string())
    }

    #[cfg_attr(mobile, tauri::mobile_entry_point)]
    pub fn run() {
        #[cfg(target_os = "windows")]
        {
            if let Err(err) = check_windows_version() {
                show_error_dialog(&err);
                std::process::exit(1);
            }
        }

        let builder = tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .setup(|app| {
                if cfg!(debug_assertions) {
                    app.handle().plugin(
                        tauri_plugin_log::Builder::default()
                            .level(log::LevelFilter::Info)
                            .build(),
                    )?;
                }
                #[cfg(debug_assertions)]
                {
                    use tauri::Manager;
                    let window = app.get_webview_window("main").unwrap();
                    window.open_devtools();
                }
                {
                    use tauri::Manager;
                    let window = app.get_webview_window("main").unwrap();
                    let win = window.clone();

                    window.on_window_event(move |event| match event {
                        tauri::WindowEvent::CloseRequested { api, .. } => {
                            use std::sync::atomic::Ordering;
                            api.prevent_close();
                            if pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
                                return;
                            }
                            pdf_engine::SHUTTING_DOWN.store(true, Ordering::SeqCst);
                            let _ = win.eval("if(window._tauriCleanup)window._tauriCleanup();");
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(300));
                                #[cfg(target_os = "windows")]
                                unsafe {
                                    use windows::Win32::System::Threading::{
                                        GetCurrentProcess, TerminateProcess,
                                    };
                                    let _ = TerminateProcess(GetCurrentProcess(), 0);
                                }
                                #[cfg(not(target_os = "windows"))]
                                std::process::exit(0);
                            });
                        }
                        tauri::WindowEvent::Destroyed => {
                            #[cfg(target_os = "windows")]
                            unsafe {
                                use windows::Win32::System::Threading::{
                                    GetCurrentProcess, TerminateProcess,
                                };
                                let _ = TerminateProcess(GetCurrentProcess(), 0);
                            }
                            #[cfg(not(target_os = "windows"))]
                            std::process::exit(0);
                        }
                        tauri::WindowEvent::DragDrop(drop_event) => match drop_event {
                            tauri::DragDropEvent::Enter { .. } => {
                                let _ = win.eval("if(window._tauriDragHover)window._tauriDragHover(true)");
                            }
                            tauri::DragDropEvent::Leave => {
                                let _ = win.eval("if(window._tauriDragHover)window._tauriDragHover(false)");
                            }
                            tauri::DragDropEvent::Drop { paths, .. } => {
                                let _ = win.eval("if(window._tauriDragHover)window._tauriDragHover(false)");
                                let valid: Vec<String> = paths
                                    .iter()
                                    .filter_map(|p| {
                                        let valid_ext = p
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .map(|e| {
                                                [
                                                    "pdf", "jpg", "jpeg", "png", "bmp", "webp",
                                                    "tiff", "tif", "ofd", "xml",
                                                ]
                                                .contains(&e.to_lowercase().as_str())
                                            })
                                            .unwrap_or(false);
                                        if valid_ext {
                                            Some(p.to_string_lossy().to_string())
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                                let json = serde_json::to_string(&valid).unwrap_or_default();
                                let js = format!(
                                    "if(window._tauriFileDrop)window._tauriFileDrop({})",
                                    json
                                );
                                let _ = win.eval(&js);
                            }
                            _ => {}
                        },
                        _ => {}
                    });
                }
                Ok(())
            });

        #[cfg(all(feature = "ocr", feature = "online-updater"))]
        let builder = builder.invoke_handler(tauri::generate_handler![
            open_invoice_files, get_printers, render_pdf_pages, render_pdf_pages_pdfium,
            check_winrt_pdf, render_and_ocr_pdf, open_url, open_file, copy_file, rename_file,
            write_text_file, read_text_file, check_path_exists, get_downloads_dir, ocr_image,
            ocr_pdf_page, check_ocr_available, extract_pdf_text, extract_pdf_texts,
            get_app_version, get_config, get_temp_dir, show_window, trim_images_batch,
            enhance_image, audit_clarity, generate_pdf_from_layout, print_pdf_file, parse_ofd,
            parse_xml_invoice, open_ofd_images, check_sumatrapdf_available, check_pdfium_available,
            cancel_download, pdfium_vector_print, pdfium_print_pdf, download_pdfium_dll,
            download_sumatrapdf, sumatrapdf_print, check_for_updates,
            updater::download_update, updater::apply_update_and_restart,
            updater::cancel_update_download, updater::check_pending_update,
            diagnostics::export_diagnostics,
        ]);

        #[cfg(all(not(feature = "ocr"), feature = "online-updater"))]
        let builder = builder.invoke_handler(tauri::generate_handler![
            open_invoice_files, get_printers, render_pdf_pages, render_pdf_pages_pdfium,
            check_winrt_pdf, open_url, open_file, copy_file, rename_file,
            write_text_file, read_text_file, check_path_exists, get_downloads_dir,
            check_ocr_available, extract_pdf_text, extract_pdf_texts,
            get_app_version, get_config, get_temp_dir, show_window, trim_images_batch,
            enhance_image, audit_clarity, generate_pdf_from_layout, print_pdf_file, parse_ofd,
            parse_xml_invoice, open_ofd_images, check_sumatrapdf_available, check_pdfium_available,
            cancel_download, pdfium_vector_print, pdfium_print_pdf, download_pdfium_dll,
            download_sumatrapdf, sumatrapdf_print, check_for_updates,
            updater::download_update, updater::apply_update_and_restart,
            updater::cancel_update_download, updater::check_pending_update,
            diagnostics::export_diagnostics,
        ]);

        #[cfg(all(feature = "ocr", not(feature = "online-updater")))]
        let builder = builder.invoke_handler(tauri::generate_handler![
            open_invoice_files, get_printers, render_pdf_pages, render_pdf_pages_pdfium,
            check_winrt_pdf, render_and_ocr_pdf, open_url, open_file, copy_file, rename_file,
            write_text_file, read_text_file, check_path_exists, get_downloads_dir, ocr_image,
            ocr_pdf_page, check_ocr_available, extract_pdf_text, extract_pdf_texts,
            get_app_version, get_config, get_temp_dir, show_window, trim_images_batch,
            enhance_image, audit_clarity, generate_pdf_from_layout, print_pdf_file, parse_ofd,
            parse_xml_invoice, open_ofd_images, check_sumatrapdf_available, check_pdfium_available,
            cancel_download, pdfium_vector_print, pdfium_print_pdf, download_pdfium_dll,
            download_sumatrapdf, sumatrapdf_print, check_for_updates,
            download_update, apply_update_and_restart, cancel_update_download, check_pending_update,
            diagnostics::export_diagnostics,
        ]);

        #[cfg(all(not(feature = "ocr"), not(feature = "online-updater")))]
        let builder = builder.invoke_handler(tauri::generate_handler![
            open_invoice_files, get_printers, render_pdf_pages, render_pdf_pages_pdfium,
            check_winrt_pdf, open_url, open_file, copy_file, rename_file,
            write_text_file, read_text_file, check_path_exists, get_downloads_dir,
            check_ocr_available, extract_pdf_text, extract_pdf_texts,
            get_app_version, get_config, get_temp_dir, show_window, trim_images_batch,
            enhance_image, audit_clarity, generate_pdf_from_layout, print_pdf_file, parse_ofd,
            parse_xml_invoice, open_ofd_images, check_sumatrapdf_available, check_pdfium_available,
            cancel_download, pdfium_vector_print, pdfium_print_pdf, download_pdfium_dll,
            download_sumatrapdf, sumatrapdf_print, check_for_updates,
            download_update, apply_update_and_restart, cancel_update_download, check_pending_update,
            diagnostics::export_diagnostics,
        ]);

        builder
            .run(tauri::generate_context!())
            .expect("error while running tauri application");
    }
}
