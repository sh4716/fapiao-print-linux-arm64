//! 国产化零依赖离线桌面服务端（Axum 本地回环 HTTP + SSE）
//!
//! 解决银河麒麟 V10 SP1（glibc 2.31）缺少 Tauri 2 所需 libwebkit2gtk-4.1、
//! 内网无法安装任何系统依赖的痛点：
//! - 静态内嵌全部前端文件（HTML/CSS/JS + 图标），单二进制无外置 Web 资源依赖
//! - 仅绑定 127.0.0.1（可选参数开放）+ 每会话随机 Token 鉴权防跨站访问
//! - 通过 `/api/invoke` 与 `/api/events` (SSE) 100% 兼容原前端 `window.__TAURI_INTERNALS__`
//! - 支持桌面原生文件/保存对话框（zenity / kdialog / yad）及无对话框环境下的浏览器上传/下载兜底
//! - 浏览器窗口关闭后自动清理临时上传目录并优雅退出

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, Notify};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use crate::core_commands;
use crate::diagnostics;
use crate::pdf_engine::{self, LayoutRenderRequest};

// 编译期直接内嵌全部前端静态资源（离线零外部文件依赖）
const ASSET_INDEX_HTML: &str = include_str!("../../src/index.html");
const ASSET_STYLES_CSS: &str = include_str!("../../src/styles.css");
const ASSET_APP_JS: &str = include_str!("../../src/app.js");
const ASSET_LAYOUT_JS: &str = include_str!("../../src/layout.js");
const ASSET_OCR_JS: &str = include_str!("../../src/ocr.js");
const ASSET_PRINT_JS: &str = include_str!("../../src/print.js");
const ASSET_BRIDGE_JS: &str = include_str!("../../src/tauri-bridge.js");
const ASSET_ICON_PNG: &[u8] = include_bytes!("../icons/128x128.png");

const TOKEN_COOKIE_NAME: &str = "ticketchan_token";
const TOKEN_HEADER_NAME: &str = "x-ticketchan-token";

#[derive(Clone, Serialize)]
struct ServerEvent {
    event: String,
    payload: serde_json::Value,
}

pub struct ServerConfig {
    pub bind_addr: String,
    /// `None` 表示优先绑定固定端口区间 18960..=18970（保障重启后 localStorage 偏好设置持久化），
    /// 全部被占用时回退系统随机端口 0；`Some(p)` 表示显式绑定端口 p（`Some(0)` 强制随机端口）。
    pub port: Option<u16>,
    pub auto_exit_on_close: bool,
    pub open_browser: bool,
}

pub struct RunningServer {
    pub launch_url: String,
    pub local_addr: SocketAddr,
    pub shutdown_notify: Arc<Notify>,
    sse_watchdog_enabled: Arc<AtomicBool>,
    server_handle: tokio::task::JoinHandle<Result<(), String>>,
}

impl RunningServer {
    pub fn set_sse_watchdog(&self, enabled: bool) {
        self.sse_watchdog_enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn trigger_shutdown(&self) {
        pdf_engine::SHUTTING_DOWN.store(true, Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
    }

    pub async fn wait(self) -> Result<(), String> {
        self.server_handle
            .await
            .map_err(|e| format!("服务后台任务异常退出: {}", e))?
    }
}

struct AppState {
    token: String,
    event_tx: broadcast::Sender<ServerEvent>,
    session_dir: PathBuf,
    upload_seq: AtomicU64,
    active_sse: AtomicUsize,
    ever_connected: AtomicBool,
    shutdown_notify: Arc<Notify>,
    sse_watchdog_enabled: Arc<AtomicBool>,
}

/// 生成不可预测的 32 位十六进制会话 Token（防局域网/跨标签页 CSRF）
fn generate_session_token() -> String {
    let mut hasher = Sha256::new();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    hasher.update(now.as_nanos().to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    let stack_var = 0u64;
    hasher.update((&stack_var as *const u64 as usize).to_le_bytes());
    #[cfg(unix)]
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let mut buf = [0u8; 32];
        if f.read_exact(&mut buf).is_ok() {
            hasher.update(buf);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        hex.push_str(&format!("{:02x}", b));
    }
    hex
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == name {
                return Some(v.trim());
            }
        }
    }
    None
}

fn is_authorized(state: &AppState, headers: &HeaderMap, query_token: Option<&str>) -> bool {
    if let Some(t) = query_token {
        if t == state.token {
            return true;
        }
    }
    if let Some(v) = headers.get(TOKEN_HEADER_NAME).and_then(|h| h.to_str().ok()) {
        if v == state.token {
            return true;
        }
    }
    if let Some(c) = extract_cookie(headers, TOKEN_COOKIE_NAME) {
        if c == state.token {
            return true;
        }
    }
    false
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

async fn serve_index(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !is_authorized(&state, &headers, q.token.as_deref()) {
        return (
            StatusCode::FORBIDDEN,
            Html("<h3>访问被拒绝：请通过「发票酱」启动程序或携带有效会话链接打开。</h3>"),
        )
            .into_response();
    }

    // 注入 favicon、会话 Token 与 tauri-bridge.js（在 app.js 之前同步执行）
    let inject = format!(
        "<link rel=\"icon\" type=\"image/png\" href=\"/favicon.png\">\n<script>window.__TICKETCHAN_TOKEN__={:?};</script>\n<script src=\"/tauri-bridge.js\"></script>\n</head>",
        state.token
    );
    let html = ASSET_INDEX_HTML.replacen("</head>", &inject, 1);

    let mut resp = Html(html).into_response();
    let cookie_val = format!(
        "{}={}; Path=/; HttpOnly; SameSite=Strict",
        TOKEN_COOKIE_NAME, state.token
    );
    if let Ok(hv) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn static_resp(content_type: &'static str, body: &'static [u8]) -> Response {
    let mut resp = Response::new(axum::body::Body::from(body));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn serve_styles() -> Response {
    static_resp("text/css; charset=utf-8", ASSET_STYLES_CSS.as_bytes())
}
async fn serve_app_js() -> Response {
    static_resp("application/javascript; charset=utf-8", ASSET_APP_JS.as_bytes())
}
async fn serve_layout_js() -> Response {
    static_resp("application/javascript; charset=utf-8", ASSET_LAYOUT_JS.as_bytes())
}
async fn serve_ocr_js() -> Response {
    static_resp("application/javascript; charset=utf-8", ASSET_OCR_JS.as_bytes())
}
async fn serve_print_js() -> Response {
    static_resp("application/javascript; charset=utf-8", ASSET_PRINT_JS.as_bytes())
}
async fn serve_bridge_js() -> Response {
    static_resp("application/javascript; charset=utf-8", ASSET_BRIDGE_JS.as_bytes())
}
async fn serve_favicon() -> Response {
    static_resp("image/png", ASSET_ICON_PNG)
}

/// SSE 生命周期守卫：连接建立递增，断开递减（窗口关闭后触发优雅退出）
struct SseGuard {
    state: Arc<AppState>,
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        self.state.active_sse.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn sse_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !is_authorized(&state, &headers, q.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    state.ever_connected.store(true, Ordering::SeqCst);
    state.active_sse.fetch_add(1, Ordering::SeqCst);
    let guard = SseGuard {
        state: Arc::clone(&state),
    };
    let rx = state.event_tx.subscribe();

    let stream =
        BroadcastStream::new(rx).filter_map(move |item| {
            let _keep_alive = &guard;
            match item {
                Ok(evt) => {
                    let json = serde_json::to_string(&evt).unwrap_or_default();
                    Some(Ok::<Event, Infallible>(Event::default().data(json)))
                }
                Err(_) => None,
            }
        });

    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("ping"),
        )
        .into_response()
}

#[derive(Deserialize)]
struct UploadQuery {
    filename: Option<String>,
    token: Option<String>,
}

fn sanitize_upload_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "upload.bin".to_string());
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "upload.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 浏览器拖拽或无原生对话框时的文件上传落盘接口（本地回环直传，保留原始文件名）
async fn handle_upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> Response {
    if !is_authorized(&state, &headers, q.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let filename = sanitize_upload_filename(q.filename.as_deref().unwrap_or("invoice.bin"));
    let seq = state.upload_seq.fetch_add(1, Ordering::SeqCst);
    // 每个上传文件放独立序号目录，既避免重名覆盖，又完整保留原始文件名供列表显示与识别
    let dir = state.session_dir.join("uploads").join(seq.to_string());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": format!("创建临时上传目录失败: {}", e) })),
        )
            .into_response();
    }
    let dest = dir.join(&filename);
    if let Err(e) = std::fs::write(&dest, &body) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": format!("保存上传文件失败: {}", e) })),
        )
            .into_response();
    }
    Json(serde_json::json!({
        "ok": true,
        "path": dest.to_string_lossy().to_string(),
        "name": filename,
        "size": body.len()
    }))
    .into_response()
}

#[derive(Deserialize)]
struct DownloadQuery {
    path: String,
    token: Option<String>,
}

/// 无原生保存对话框时的浏览器下载兜底接口（严格限制仅允许下载会话导出目录内文件）
async fn handle_download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<DownloadQuery>,
) -> Response {
    if !is_authorized(&state, &headers, q.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    let exports_dir = state.session_dir.join("exports");
    let _ = std::fs::create_dir_all(&exports_dir);
    let canon_exports = match std::fs::canonicalize(&exports_dir) {
        Ok(p) => p,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "exports dir error").into_response(),
    };
    let canon_target = match std::fs::canonicalize(&q.path) {
        Ok(p) => p,
        Err(_) => return (StatusCode::NOT_FOUND, "file not found").into_response(),
    };
    if !canon_target.starts_with(&canon_exports) {
        return (StatusCode::FORBIDDEN, "forbidden path").into_response();
    }

    let bytes = match std::fs::read(&canon_target) {
        Ok(b) => b,
        Err(_) => return (StatusCode::NOT_FOUND, "read failed").into_response(),
    };
    let fname = canon_target
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "download.bin".to_string());
    let content_type = if fname.to_ascii_lowercase().ends_with(".pdf") {
        "application/pdf"
    } else if fname.to_ascii_lowercase().ends_with(".csv") {
        "text/csv; charset=utf-8"
    } else if fname.to_ascii_lowercase().ends_with(".json") {
        "application/json; charset=utf-8"
    } else if fname.to_ascii_lowercase().ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    };

    let mut resp = Response::new(axum::body::Body::from(bytes));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    // RFC 5987 UTF-8 filename encoding
    let encoded_name = percent_encode_utf8(&fname);
    if let Ok(hv) = HeaderValue::from_str(&format!(
        "attachment; filename=\"download\"; filename*=UTF-8''{}",
        encoded_name
    )) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, hv);
    }
    resp
}

fn percent_encode_utf8(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

async fn handle_shutdown(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !is_authorized(&state, &headers, q.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    pdf_engine::SHUTTING_DOWN.store(true, Ordering::SeqCst);
    #[cfg(unix)]
    crate::linux_webview::request_quit();
    state.shutdown_notify.notify_waiters();
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct InvokeRequest {
    cmd: String,
    #[serde(default)]
    args: serde_json::Value,
}

#[derive(Serialize)]
struct InvokeResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn ok_val<T: Serialize>(v: T) -> Result<serde_json::Value, String> {
    serde_json::to_value(v).map_err(|e| format!("序列化返回结果失败: {}", e))
}

fn req_str(args: &serde_json::Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("缺少参数: {}", key))
}

fn opt_str(args: &serde_json::Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn opt_bool(args: &serde_json::Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| v.as_bool())
}

fn opt_u32(args: &serde_json::Value, key: &str) -> Option<u32> {
    args.get(key).and_then(|v| v.as_u64()).map(|n| n as u32)
}

fn opt_f32(args: &serde_json::Value, key: &str) -> Option<f32> {
    args.get(key).and_then(|v| v.as_f64()).map(|n| n as f32)
}

async fn handle_invoke(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<InvokeRequest>,
) -> Response {
    if !is_authorized(&state, &headers, None) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(InvokeResponse {
                ok: false,
                data: None,
                error: Some("未授权的会话请求".to_string()),
            }),
        )
            .into_response();
    }

    let result = dispatch_command(Arc::clone(&state), req.cmd, req.args).await;
    match result {
        Ok(data) => Json(InvokeResponse {
            ok: true,
            data: Some(data),
            error: None,
        })
        .into_response(),
        Err(err) => Json(InvokeResponse {
            ok: false,
            data: None,
            error: Some(err),
        })
        .into_response(),
    }
}

async fn dispatch_command(
    state: Arc<AppState>,
    cmd: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match cmd.as_str() {
        "open_invoice_files" => {
            let paths: Vec<String> = serde_json::from_value(
                args.get("paths").cloned().unwrap_or(serde_json::Value::Array(vec![])),
            )
            .map_err(|e| format!("参数 paths 解析失败: {}", e))?;
            let res = tokio::task::spawn_blocking(move || core_commands::open_invoice_files(paths))
                .await
                .map_err(|e| format!("文件读取任务失败: {}", e))??;
            ok_val(res)
        }
        "parse_ofd" => {
            let ofd_path = req_str(&args, "ofdPath")?;
            let res = tokio::task::spawn_blocking(move || core_commands::parse_ofd(&ofd_path))
                .await
                .map_err(|e| format!("OFD 解析任务失败: {}", e))??;
            ok_val(res)
        }
        "parse_xml_invoice" => {
            let xml_path = req_str(&args, "xmlPath")?;
            let res =
                tokio::task::spawn_blocking(move || core_commands::parse_xml_invoice(&xml_path))
                    .await
                    .map_err(|e| format!("XML 解析任务失败: {}", e))??;
            ok_val(res)
        }
        "open_ofd_images" => {
            let ofd_path = req_str(&args, "ofdPath")?;
            let res =
                tokio::task::spawn_blocking(move || core_commands::open_ofd_images(&ofd_path))
                    .await
                    .map_err(|e| format!("OFD 图像提取失败: {}", e))??;
            ok_val(res)
        }
        "get_printers" => {
            let res = tokio::task::spawn_blocking(core_commands::get_printers)
                .await
                .map_err(|e| format!("获取打印机列表失败: {}", e))??;
            ok_val(res)
        }
        "render_pdf_pages" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let dpi = opt_u32(&args, "dpi");
            let use_jpeg = opt_bool(&args, "useJpeg");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::render_pdf_pages(&pdf_path, dpi, use_jpeg)
            })
            .await
            .map_err(|e| format!("PDF 渲染任务失败: {}", e))??;
            ok_val(res)
        }
        "render_pdf_pages_pdfium" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let dpi = opt_u32(&args, "dpi");
            let use_jpeg = opt_bool(&args, "useJpeg");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::render_pdf_pages_pdfium(&pdf_path, dpi, use_jpeg)
            })
            .await
            .map_err(|e| format!("PDFium 渲染任务失败: {}", e))??;
            ok_val(res)
        }
        "check_winrt_pdf" => ok_val(core_commands::check_winrt_pdf()),
        "check_pdfium_available" => ok_val(core_commands::check_pdfium_available()),
        "check_sumatrapdf_available" => ok_val(core_commands::check_sumatrapdf_available()),
        "check_ocr_available" => ok_val(core_commands::check_ocr_available()),
        "get_app_version" => ok_val(core_commands::get_app_version()),
        "get_config" => {
            let mut cfg = core_commands::get_config(true);
            if let Some(obj) = cfg.as_object_mut() {
                obj.insert(
                    "exportsDir".to_string(),
                    serde_json::Value::String(
                        state.session_dir.join("exports").to_string_lossy().to_string(),
                    ),
                );
            }
            Ok(cfg)
        }
        "get_downloads_dir" => ok_val(core_commands::get_downloads_dir()?),
        "get_temp_dir" => ok_val(core_commands::get_temp_dir()?),
        "show_window" => Ok(serde_json::Value::Null),
        "cancel_download" | "cancel_update_download" => Ok(serde_json::Value::Null),
        "check_pending_update" => ok_val("none"),
        "check_for_updates" => {
            let cur = core_commands::get_app_version();
            Ok(serde_json::json!({
                "has_update": false,
                "current_version": cur,
                "latest_version": cur,
                "release_notes": "",
                "release_url": "",
                "published_at": "",
                "assets": [],
                "channel": "stable",
                "is_prerelease": false
            }))
        }
        "download_pdfium_dll" => Err(format!(
            "当前为离线国产化模式，不执行在线下载。请确保离线包内 tools/{} 文件完整。",
            crate::pdfium_print::PDFIUM_LIB_NAME
        )),
        "download_sumatrapdf" => {
            Err("Linux/银河麒麟版直接使用系统 CUPS 打印，无需下载 SumatraPDF。".to_string())
        }
        "open_file" => {
            let path = req_str(&args, "path")?;
            core_commands::open_file(&path)?;
            Ok(serde_json::Value::Null)
        }
        "open_url" => {
            let url = req_str(&args, "url")?;
            core_commands::open_url(&url)?;
            Ok(serde_json::Value::Null)
        }
        "check_path_exists" => {
            let path = req_str(&args, "path")?;
            Ok(core_commands::check_path_exists(&path))
        }
        "copy_file" => {
            let src = req_str(&args, "srcPath")?;
            let dest = req_str(&args, "destPath")?;
            tokio::task::spawn_blocking(move || core_commands::copy_file(&src, &dest))
                .await
                .map_err(|e| format!("文件复制任务失败: {}", e))?
        }
        "rename_file" => {
            let src = req_str(&args, "srcPath")?;
            let dest = req_str(&args, "destPath")?;
            tokio::task::spawn_blocking(move || core_commands::rename_file(&src, &dest))
                .await
                .map_err(|e| format!("文件重命名任务失败: {}", e))?
        }
        "write_text_file" => {
            let path = req_str(&args, "path")?;
            let content = req_str(&args, "content")?;
            tokio::task::spawn_blocking(move || core_commands::write_text_file(&path, &content))
                .await
                .map_err(|e| format!("写入文件任务失败: {}", e))?
        }
        "read_text_file" => {
            let path = req_str(&args, "path")?;
            let text = tokio::task::spawn_blocking(move || core_commands::read_text_file(&path))
                .await
                .map_err(|e| format!("读取文件任务失败: {}", e))??;
            ok_val(text)
        }
        "extract_pdf_text" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let page_idx = opt_u32(&args, "pageIdx").unwrap_or(0);
            let res = tokio::task::spawn_blocking(move || {
                core_commands::extract_pdf_text(&pdf_path, page_idx)
            })
            .await
            .map_err(|e| format!("PDF文字提取任务失败: {}", e))??;
            ok_val(res)
        }
        "extract_pdf_texts" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let page_indices: Vec<u32> = serde_json::from_value(
                args.get("pageIndices")
                    .cloned()
                    .unwrap_or(serde_json::Value::Array(vec![])),
            )
            .map_err(|e| format!("参数 pageIndices 解析失败: {}", e))?;
            let res = tokio::task::spawn_blocking(move || {
                core_commands::extract_pdf_texts(&pdf_path, &page_indices)
            })
            .await
            .map_err(|e| format!("PDF文字提取任务失败: {}", e))??;
            ok_val(res)
        }
        "trim_images_batch" => {
            let data_urls: Vec<String> = serde_json::from_value(
                args.get("dataUrls")
                    .cloned()
                    .unwrap_or(serde_json::Value::Array(vec![])),
            )
            .map_err(|e| format!("参数 dataUrls 解析失败: {}", e))?;
            let pad = opt_u32(&args, "pad");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::trim_images_batch(data_urls, pad)
            })
            .await
            .map_err(|e| format!("批量裁剪任务失败: {}", e))?;
            ok_val(res)
        }
        "enhance_image" => {
            let file_path = req_str(&args, "filePath")?;
            let res =
                tokio::task::spawn_blocking(move || core_commands::enhance_image(&file_path))
                    .await
                    .map_err(|e| format!("图片增强任务失败: {}", e))??;
            ok_val(res)
        }
        "audit_clarity" => {
            let request: LayoutRenderRequest = serde_json::from_value(
                args.get("request").cloned().unwrap_or(serde_json::Value::Null),
            )
            .map_err(|e| format!("参数 request 解析失败: {}", e))?;
            let res = tokio::task::spawn_blocking(move || core_commands::audit_clarity(&request))
                .await
                .map_err(|e| format!("清晰度体检任务失败: {}", e))?;
            ok_val(res)
        }
        "generate_pdf_from_layout" => {
            let request: LayoutRenderRequest = serde_json::from_value(
                args.get("request").cloned().unwrap_or(serde_json::Value::Null),
            )
            .map_err(|e| format!("参数 request 解析失败: {}", e))?;
            let output_path = req_str(&args, "outputPath")?;
            let direct_print = opt_bool(&args, "directPrint");
            let printer_name = opt_str(&args, "printerName");
            let print_after = opt_bool(&args, "printAfter");
            let tx = state.event_tx.clone();
            let progress_cb: pdf_engine::ProgressFn = Box::new(move |phase, current, total| {
                let _ = tx.send(ServerEvent {
                    event: "pdf-progress".to_string(),
                    payload: serde_json::json!({
                        "phase": phase,
                        "current": current,
                        "total": total,
                    }),
                });
            });
            let res = tokio::task::spawn_blocking(move || {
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
            .map_err(|e| format!("PDF生成任务失败: {}", e))??;
            ok_val(res)
        }
        "print_pdf_file" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let direct_print = opt_bool(&args, "directPrint");
            let printer_name = opt_str(&args, "printerName");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::print_pdf_file(&pdf_path, direct_print, printer_name)
            })
            .await
            .map_err(|e| format!("打印任务失败: {}", e))??;
            ok_val(res)
        }
        "pdfium_vector_print" => {
            let request: LayoutRenderRequest = serde_json::from_value(
                args.get("request").cloned().unwrap_or(serde_json::Value::Null),
            )
            .map_err(|e| format!("参数 request 解析失败: {}", e))?;
            let printer_name = opt_str(&args, "printerName");
            let copies = opt_u32(&args, "copies").unwrap_or(1);
            let duplex = opt_bool(&args, "duplex").unwrap_or(false);
            let collate = opt_bool(&args, "collate").unwrap_or(false);
            let tx1 = state.event_tx.clone();
            let tx2 = state.event_tx.clone();
            let gen_cb: pdf_engine::ProgressFn = Box::new(move |phase, current, total| {
                let _ = tx1.send(ServerEvent {
                    event: "pdf-progress".to_string(),
                    payload: serde_json::json!({
                        "phase": phase,
                        "current": current,
                        "total": total,
                    }),
                });
            });
            let print_cb = move |current: u32, total: u32| {
                let _ = tx2.send(ServerEvent {
                    event: "pdf-progress".to_string(),
                    payload: serde_json::json!({
                        "phase": "print",
                        "current": current,
                        "total": total,
                    }),
                });
            };
            let res = tokio::task::spawn_blocking(move || {
                core_commands::direct_print_layout(
                    &request,
                    printer_name,
                    copies,
                    duplex,
                    collate,
                    Some(gen_cb),
                    Some(&print_cb),
                )
            })
            .await
            .map_err(|e| format!("打印任务失败: {}", e))??;
            ok_val(res)
        }
        "pdfium_print_pdf" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let printer_name = opt_str(&args, "printerName");
            let copies = opt_u32(&args, "copies").unwrap_or(1);
            let duplex = opt_bool(&args, "duplex").unwrap_or(false);
            let collate = opt_bool(&args, "collate").unwrap_or(false);
            let color_mode = opt_str(&args, "colorMode").unwrap_or_else(|| "color".to_string());
            let paper_w = opt_f32(&args, "paperW").unwrap_or(210.0);
            let paper_h = opt_f32(&args, "paperH").unwrap_or(297.0);
            let tx = state.event_tx.clone();
            let print_cb = move |current: u32, total: u32| {
                let _ = tx.send(ServerEvent {
                    event: "pdf-progress".to_string(),
                    payload: serde_json::json!({
                        "phase": "print",
                        "current": current,
                        "total": total,
                    }),
                });
            };
            let res = tokio::task::spawn_blocking(move || {
                core_commands::direct_print_existing_pdf(
                    &pdf_path,
                    printer_name,
                    copies,
                    duplex,
                    collate,
                    &color_mode,
                    paper_w,
                    paper_h,
                    Some(&print_cb),
                )
            })
            .await
            .map_err(|e| format!("打印任务失败: {}", e))??;
            ok_val(res)
        }
        "sumatrapdf_print" => {
            // Linux 上透明转交 CUPS 静默打印，防止旧配置误走 SumatraPDF 报错
            let pdf_path = req_str(&args, "pdfPath")?;
            let printer_name = opt_str(&args, "printerName");
            let copies = opt_u32(&args, "copies").unwrap_or(1);
            let duplex = opt_bool(&args, "duplex").unwrap_or(false);
            let color_mode = opt_str(&args, "colorMode").unwrap_or_else(|| "color".to_string());
            let paper_w = opt_f32(&args, "paperW").unwrap_or(210.0);
            let paper_h = opt_f32(&args, "paperH").unwrap_or(297.0);
            let res = tokio::task::spawn_blocking(move || {
                core_commands::direct_print_existing_pdf(
                    &pdf_path,
                    printer_name,
                    copies,
                    duplex,
                    false,
                    &color_mode,
                    paper_w,
                    paper_h,
                    None,
                )
            })
            .await
            .map_err(|e| format!("打印任务失败: {}", e))??;
            ok_val(res)
        }
        "export_diagnostics" => {
            let files: Vec<diagnostics::DiagItem> = serde_json::from_value(
                args.get("files")
                    .cloned()
                    .unwrap_or(serde_json::Value::Array(vec![])),
            )
            .map_err(|e| format!("参数 files 解析失败: {}", e))?;
            let exported_at = opt_str(&args, "exportedAt").unwrap_or_default();
            let report = tokio::task::spawn_blocking(move || {
                diagnostics::build_report(&files, &exported_at)
            })
            .await
            .map_err(|e| format!("诊断报告任务失败: {}", e))?;
            ok_val(report)
        }
        #[cfg(feature = "ocr")]
        "ocr_image" => {
            let data_url = opt_str(&args, "dataUrl").unwrap_or_default();
            let file_path = opt_str(&args, "filePath");
            let ocr_precision = opt_str(&args, "ocrPrecision");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::ocr_image(&data_url, file_path.as_deref(), ocr_precision.as_deref())
            })
            .await
            .map_err(|e| format!("OCR任务失败: {}", e))??;
            ok_val(res)
        }
        #[cfg(feature = "ocr")]
        "ocr_pdf_page" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let page_index = opt_u32(&args, "pageIndex").unwrap_or(0);
            let dpi = opt_u32(&args, "dpi");
            let ocr_precision = opt_str(&args, "ocrPrecision");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::ocr_pdf_page(
                    &pdf_path,
                    page_index,
                    dpi,
                    ocr_precision.as_deref(),
                )
            })
            .await
            .map_err(|e| format!("OCR任务失败: {}", e))??;
            ok_val(res)
        }
        #[cfg(feature = "ocr")]
        "render_and_ocr_pdf" => {
            let pdf_path = req_str(&args, "pdfPath")?;
            let dpi = opt_u32(&args, "dpi");
            let ocr_precision = opt_str(&args, "ocrPrecision");
            let res = tokio::task::spawn_blocking(move || {
                core_commands::render_and_ocr_pdf(&pdf_path, dpi, ocr_precision.as_deref())
            })
            .await
            .map_err(|e| format!("渲染+OCR任务失败: {}", e))??;
            ok_val(res)
        }
        "plugin:dialog|open" => {
            let opts = args.get("options").cloned().unwrap_or(serde_json::Value::Null);
            let title = opts.get("title").and_then(|v| v.as_str()).map(|s| s.to_string());
            let multiple = opts.get("multiple").and_then(|v| v.as_bool()).unwrap_or(false);
            let directory = opts.get("directory").and_then(|v| v.as_bool()).unwrap_or(false);
            let filters = parse_dialog_filters(opts.get("filters"));
            handle_dialog_open(title, multiple, directory, filters).await
        }
        "plugin:dialog|save" => {
            let opts = args.get("options").cloned().unwrap_or(serde_json::Value::Null);
            let title = opts.get("title").and_then(|v| v.as_str()).map(|s| s.to_string());
            let default_path = opts
                .get("defaultPath")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let filters = parse_dialog_filters(opts.get("filters"));
            handle_dialog_save(title, default_path, filters).await
        }
        other => Err(format!("不支持的命令: {}", other)),
    }
}

#[allow(dead_code)]
#[derive(Clone)]
struct SimpleFilter {
    name: String,
    extensions: Vec<String>,
}

fn parse_dialog_filters(v: Option<&serde_json::Value>) -> Vec<SimpleFilter> {
    let mut out = Vec::new();
    if let Some(arr) = v.and_then(|x| x.as_array()) {
        for item in arr {
            let name = item
                .get("name")
                .and_then(|s| s.as_str())
                .unwrap_or("文件")
                .to_string();
            let extensions = item
                .get("extensions")
                .and_then(|e| e.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            out.push(SimpleFilter { name, extensions });
        }
    }
    out
}

async fn handle_dialog_open(
    title: Option<String>,
    multiple: bool,
    directory: bool,
    filters: Vec<SimpleFilter>,
) -> Result<serde_json::Value, String> {
    #[cfg(unix)]
    {
        let res = tokio::task::spawn_blocking(move || {
            let lf: Vec<crate::linux_print::DialogFilter> = filters
                .into_iter()
                .map(|f| crate::linux_print::DialogFilter {
                    name: f.name,
                    extensions: f.extensions,
                })
                .collect();
            if crate::linux_webview::is_gtk_window_active() {
                match crate::linux_webview::gtk_open_dialog(
                    title.as_deref(),
                    multiple,
                    directory,
                    &lf,
                ) {
                    Ok(v) => return Ok(v),
                    Err(e) if e != "NO_NATIVE_DIALOG" => return Err(e),
                    Err(_) => {}
                }
            }
            crate::linux_print::native_open_dialog(title.as_deref(), multiple, directory, &lf)
        })
        .await
        .map_err(|e| format!("打开对话框任务失败: {}", e))??;

        return Ok(match res {
            None => serde_json::Value::Null,
            Some(paths) => {
                if directory || !multiple {
                    serde_json::Value::String(paths.into_iter().next().unwrap_or_default())
                } else {
                    serde_json::json!(paths)
                }
            }
        });
    }

    #[cfg(not(unix))]
    {
        let _ = (title, multiple, directory, filters);
        Err("NO_NATIVE_DIALOG".to_string())
    }
}

async fn handle_dialog_save(
    title: Option<String>,
    default_path: Option<String>,
    filters: Vec<SimpleFilter>,
) -> Result<serde_json::Value, String> {
    #[cfg(unix)]
    {
        let res = tokio::task::spawn_blocking(move || {
            let lf: Vec<crate::linux_print::DialogFilter> = filters
                .into_iter()
                .map(|f| crate::linux_print::DialogFilter {
                    name: f.name,
                    extensions: f.extensions,
                })
                .collect();
            if crate::linux_webview::is_gtk_window_active() {
                match crate::linux_webview::gtk_save_dialog(
                    title.as_deref(),
                    default_path.as_deref(),
                    &lf,
                ) {
                    Ok(v) => return Ok(v),
                    Err(e) if e != "NO_NATIVE_DIALOG" => return Err(e),
                    Err(_) => {}
                }
            }
            crate::linux_print::native_save_dialog(title.as_deref(), default_path.as_deref(), &lf)
        })
        .await
        .map_err(|e| format!("保存对话框任务失败: {}", e))??;

        return Ok(match res {
            None => serde_json::Value::Null,
            Some(path) => serde_json::Value::String(path),
        });
    }

    #[cfg(not(unix))]
    {
        let _ = (title, default_path, filters);
        Err("NO_NATIVE_DIALOG".to_string())
    }
}

async fn bind_preferred_listener(
    bind_addr: &str,
    requested_port: Option<u16>,
) -> Result<tokio::net::TcpListener, String> {
    if let Some(p) = requested_port {
        let addr = format!("{}:{}", bind_addr, p);
        return tokio::net::TcpListener::bind(&addr)
            .await
            .map_err(|e| format!("绑定本地监听地址 {} 失败: {}", addr, e));
    }
    // 优先尝试固定端口段（确保浏览器 / WebKit2GTK 重启后同源 localStorage 偏好设置不丢失）
    for p in 18960u16..=18970u16 {
        let addr = format!("{}:{}", bind_addr, p);
        if let Ok(l) = tokio::net::TcpListener::bind(&addr).await {
            return Ok(l);
        }
    }
    let fallback = format!("{}:0", bind_addr);
    tokio::net::TcpListener::bind(&fallback)
        .await
        .map_err(|e| format!("绑定本地监听地址 {} 失败: {}", fallback, e))
}

/// 启动离线独立桌面后台服务，返回可控制的 `RunningServer`（用于与主线程 GTK3 原生窗口协同）
pub async fn start_server(cfg: ServerConfig) -> Result<RunningServer, String> {
    let token = generate_session_token();
    let (event_tx, _) = broadcast::channel::<ServerEvent>(256);
    let session_dir = std::env::temp_dir().join(format!("ticketchan_session_{}", std::process::id()));
    let _ = std::fs::create_dir_all(session_dir.join("uploads"));
    let _ = std::fs::create_dir_all(session_dir.join("exports"));

    let shutdown_notify = Arc::new(Notify::new());
    let sse_watchdog_enabled = Arc::new(AtomicBool::new(cfg.auto_exit_on_close));
    let state = Arc::new(AppState {
        token: token.clone(),
        event_tx,
        session_dir: session_dir.clone(),
        upload_seq: AtomicU64::new(1),
        active_sse: AtomicUsize::new(0),
        ever_connected: AtomicBool::new(false),
        shutdown_notify: Arc::clone(&shutdown_notify),
        sse_watchdog_enabled: Arc::clone(&sse_watchdog_enabled),
    });

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/index.html", get(serve_index))
        .route("/styles.css", get(serve_styles))
        .route("/app.js", get(serve_app_js))
        .route("/layout.js", get(serve_layout_js))
        .route("/ocr.js", get(serve_ocr_js))
        .route("/print.js", get(serve_print_js))
        .route("/tauri-bridge.js", get(serve_bridge_js))
        .route("/favicon.png", get(serve_favicon))
        .route("/api/events", get(sse_events))
        .route("/api/invoke", post(handle_invoke))
        .route("/api/upload", post(handle_upload))
        .route("/api/download", get(handle_download))
        .route("/api/shutdown", post(handle_shutdown))
        // 支持大体积 PDF / 扫描件 base64 与原始上传（最大 256MB）
        .layer(DefaultBodyLimit::max(256 * 1024 * 1024))
        .with_state(Arc::clone(&state));

    let listener = bind_preferred_listener(&cfg.bind_addr, cfg.port).await?;
    let local_addr: SocketAddr = listener
        .local_addr()
        .map_err(|e| format!("获取监听端口失败: {}", e))?;

    let display_host = if cfg.bind_addr == "0.0.0.0" {
        "127.0.0.1"
    } else {
        cfg.bind_addr.as_str()
    };
    let launch_url = format!("http://{}:{}/?token={}", display_host, local_addr.port(), token);

    println!(
        "发票酱 v{} 国产化离线独立版 ({} / {} / {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(feature = "ocr") { "OCR版" } else { "轻量版" }
    );
    println!("本地访问地址: {}", launch_url);

    // 浏览器窗口关闭自动退出监控（4 秒宽限期，确保 F5 刷新页面不误退出）
    let wd_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut idle_secs = 0u32;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if !wd_state.sse_watchdog_enabled.load(Ordering::SeqCst) {
                idle_secs = 0;
                continue;
            }
            if wd_state.ever_connected.load(Ordering::SeqCst)
                && wd_state.active_sse.load(Ordering::SeqCst) == 0
            {
                idle_secs += 1;
                if idle_secs >= 4 {
                    pdf_engine::SHUTTING_DOWN.store(true, Ordering::SeqCst);
                    wd_state.shutdown_notify.notify_waiters();
                    break;
                }
            } else {
                idle_secs = 0;
            }
        }
    });

    // Ctrl+C 优雅退出（同时通知原生 GTK 窗口关闭）
    let ctrlc_notify = Arc::clone(&shutdown_notify);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        pdf_engine::SHUTTING_DOWN.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        crate::linux_webview::request_quit();
        ctrlc_notify.notify_waiters();
    });

    let serve_shutdown = Arc::clone(&shutdown_notify);
    let server_handle = tokio::spawn(async move {
        let res = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                serve_shutdown.notified().await;
            })
            .await
            .map_err(|e| format!("本地服务运行异常: {}", e));
        // 清理本会话临时上传/导出文件
        let _ = std::fs::remove_dir_all(&session_dir);
        res
    });

    if cfg.open_browser {
        #[cfg(unix)]
        match crate::linux_print::launch_desktop_browser(&launch_url) {
            Ok(browser) => println!("已拉起桌面浏览器窗口: {}", browser),
            Err(e) => eprintln!("提示: {}（请手动复制上方地址到浏览器打开）", e),
        }
        #[cfg(target_os = "windows")]
        {
            let _ = core_commands::open_url(&launch_url);
        }
    }

    Ok(RunningServer {
        launch_url,
        local_addr,
        shutdown_notify,
        sse_watchdog_enabled,
        server_handle,
    })
}

/// 启动离线独立桌面服务并阻塞等待退出（浏览器模式或无头服务模式）
pub async fn run_server(cfg: ServerConfig) -> Result<(), String> {
    let server = start_server(cfg).await?;
    server.wait().await
}
