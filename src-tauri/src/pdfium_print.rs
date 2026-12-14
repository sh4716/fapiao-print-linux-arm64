#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::LazyLock;

#[cfg(target_os = "windows")]
use windows::core::PCWSTR;
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Gdi::*;
// GDI 打印 thunk（StartDocW/EndDoc/StartPage 等）在 windows 0.58 中位于 Storage::Xps 模块
#[cfg(target_os = "windows")]
use windows::Win32::Storage::Xps::*;

type FPDF_DOCUMENT = *mut c_void;
type FPDF_PAGE = *mut c_void;
type FPDF_BITMAP = *mut c_void;

#[cfg(target_os = "windows")]
type FnRenderPage = unsafe extern "C" fn(*mut c_void, FPDF_PAGE, i32, i32, i32, i32, i32, i32);

#[cfg(target_os = "windows")]
extern "C" {
    fn SafeCallRenderPage(
        func: FnRenderPage,
        dc: *mut c_void,
        page: FPDF_PAGE,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        rotate: i32,
        flags: i32,
    ) -> u32;
}

#[allow(non_snake_case)]
#[repr(C)]
struct FPDF_LIBRARY_CONFIG {
    version: i32,
    m_pUserFontPaths: *const *const c_char,
    m_pIsolate: *mut c_void,
    m_v8EmbedderSlot: u32,
}

type FnInitLibrary = unsafe extern "C" fn();
type FnInitLibraryWithConfig = unsafe extern "C" fn(*const FPDF_LIBRARY_CONFIG);
type FnDestroyLibrary = unsafe extern "C" fn();
type FnLoadMemDocument = unsafe extern "C" fn(*const c_void, i32, *const u8) -> FPDF_DOCUMENT;
type FnGetPageCount = unsafe extern "C" fn(FPDF_DOCUMENT) -> i32;
type FnGetPageWidthF = unsafe extern "C" fn(FPDF_PAGE) -> f32;
type FnGetPageHeightF = unsafe extern "C" fn(FPDF_PAGE) -> f32;
type FnLoadPage = unsafe extern "C" fn(FPDF_DOCUMENT, i32) -> FPDF_PAGE;
type FnClosePage = unsafe extern "C" fn(FPDF_PAGE);
type FnCloseDocument = unsafe extern "C" fn(FPDF_DOCUMENT);
type FnGetLastError = unsafe extern "C" fn() -> i32;
type FnBitmapCreate = unsafe extern "C" fn(i32, i32, i32) -> FPDF_BITMAP;
type FnBitmapFillRect = unsafe extern "C" fn(FPDF_BITMAP, i32, i32, i32, i32, u32);
type FnRenderPageBitmap = unsafe extern "C" fn(FPDF_BITMAP, FPDF_PAGE, i32, i32, i32, i32, i32, i32);
type FnBitmapGetBuffer = unsafe extern "C" fn(FPDF_BITMAP) -> *mut c_void;
type FnBitmapGetStride = unsafe extern "C" fn(FPDF_BITMAP) -> i32;
type FnBitmapDestroy = unsafe extern "C" fn(FPDF_BITMAP);

const FPDF_ANNOT: i32 = 0x01;
#[cfg(target_os = "windows")]
const FPDF_PRINTING: i32 = 0x800;

const FPDF_ERR_SUCCESS: i32 = 0;
const FPDF_ERR_UNKNOWN: i32 = 1;
const FPDF_ERR_FILE: i32 = 2;
const FPDF_ERR_FORMAT: i32 = 3;
const FPDF_ERR_PASSWORD: i32 = 4;
const FPDF_ERR_SECURITY: i32 = 5;
const FPDF_ERR_PAGE: i32 = 6;

struct PdfiumFuncs {
    init_library: FnInitLibrary,
    init_library_with_config: Option<FnInitLibraryWithConfig>,
    _destroy_library: FnDestroyLibrary,
    load_mem_document: FnLoadMemDocument,
    get_page_count: FnGetPageCount,
    get_page_width_f: FnGetPageWidthF,
    get_page_height_f: FnGetPageHeightF,
    load_page: FnLoadPage,
    #[cfg(target_os = "windows")]
    render_page: Option<FnRenderPage>,
    close_page: FnClosePage,
    close_document: FnCloseDocument,
    get_last_error: FnGetLastError,
    bitmap_create: FnBitmapCreate,
    bitmap_fill_rect: FnBitmapFillRect,
    render_page_bitmap: FnRenderPageBitmap,
    bitmap_get_buffer: FnBitmapGetBuffer,
    bitmap_get_stride: FnBitmapGetStride,
    bitmap_destroy: FnBitmapDestroy,
}

struct PdfiumState {
    _lib: libloading::Library,
    funcs: PdfiumFuncs,
    // Keep C strings alive for PDFium's lifetime when FPDF_InitLibraryWithConfig is used
    _font_path_cstrings: Vec<CString>,
    _font_path_ptrs: Vec<*const c_char>,
}

// SAFETY: Access is serialized through PDFIUM Mutex; raw pointers point to owned immutable CStrings inside PdfiumState.
unsafe impl Send for PdfiumState {}

static PDFIUM: LazyLock<std::sync::Mutex<Option<PdfiumState>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));

#[cfg(target_os = "windows")]
pub const PDFIUM_LIB_NAME: &str = "pdfium.dll";
#[cfg(target_os = "linux")]
pub const PDFIUM_LIB_NAME: &str = "libpdfium.so";
#[cfg(target_os = "macos")]
pub const PDFIUM_LIB_NAME: &str = "libpdfium.dylib";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub const PDFIUM_LIB_NAME: &str = "libpdfium.so";

fn collect_pdfium_font_dirs() -> (Vec<CString>, Vec<*const c_char>) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let bundled_fonts = parent.join("fonts");
            if bundled_fonts.is_dir() {
                dirs.push(bundled_fonts);
            }
            let share_fonts = parent.join("../share/ticketchan/fonts");
            if share_fonts.is_dir() {
                dirs.push(share_fonts);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for p in [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/usr/share/fonts/truetype",
            "/usr/share/fonts/opentype",
        ] {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                dirs.push(pb);
            }
        }
        if let Some(home) = dirs::home_dir() {
            let user_fonts = home.join(".local/share/fonts");
            if user_fonts.is_dir() {
                dirs.push(user_fonts);
            }
            let dot_fonts = home.join(".fonts");
            if dot_fonts.is_dir() {
                dirs.push(dot_fonts);
            }
        }
    }

    let cstrings: Vec<CString> = dirs
        .into_iter()
        .filter_map(|p| CString::new(p.to_string_lossy().as_bytes()).ok())
        .collect();
    let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(ptr::null());
    (cstrings, ptrs)
}

fn with_pdfium<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce(&PdfiumFuncs) -> Result<R, String>,
{
    let mut guard = PDFIUM.lock().map_err(|_| "PDFium 互斥锁异常".to_string())?;
    if guard.is_none() {
        let lib = load_pdfium_lib()?;
        let funcs = get_pdfium_funcs(&lib)?;
        let (font_cstrings, font_ptrs) = collect_pdfium_font_dirs();
        if let (Some(init_cfg), true) = (funcs.init_library_with_config, !font_cstrings.is_empty()) {
            let cfg = FPDF_LIBRARY_CONFIG {
                version: 2,
                m_pUserFontPaths: font_ptrs.as_ptr(),
                m_pIsolate: ptr::null_mut(),
                m_v8EmbedderSlot: 0,
            };
            unsafe { init_cfg(&cfg) };
            log::info!("PDFium library initialized with {} font dirs", font_cstrings.len());
        } else {
            unsafe { (funcs.init_library)() };
            log::info!("PDFium library initialized");
        }
        *guard = Some(PdfiumState {
            _lib: lib,
            funcs,
            _font_path_cstrings: font_cstrings,
            _font_path_ptrs: font_ptrs,
        });
    }
    let state = guard.as_ref().unwrap();
    f(&state.funcs)
}

fn candidate_pdfium_paths() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(env_path) = std::env::var("TICKETCHAN_PDFIUM_PATH") {
        let p = PathBuf::from(env_path.trim());
        if !p.as_os_str().is_empty() {
            candidates.push(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("tools").join(PDFIUM_LIB_NAME));
            candidates.push(parent.join(PDFIUM_LIB_NAME));
            candidates.push(parent.join("lib").join(PDFIUM_LIB_NAME));
            candidates.push(parent.join("../lib").join(PDFIUM_LIB_NAME));
            candidates.push(parent.join("../lib/ticketchan").join(PDFIUM_LIB_NAME));
        }
    }
    #[cfg(target_os = "linux")]
    {
        candidates.push(PathBuf::from("/usr/lib/aarch64-linux-gnu/libpdfium.so"));
        candidates.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libpdfium.so"));
        candidates.push(PathBuf::from("/usr/lib/loongarch64-linux-gnu/libpdfium.so"));
        candidates.push(PathBuf::from("/usr/local/lib/libpdfium.so"));
        candidates.push(PathBuf::from("/usr/lib/libpdfium.so"));
    }
    candidates
}

fn load_pdfium_lib() -> Result<libloading::Library, String> {
    for path in candidate_pdfium_paths() {
        if path.exists() {
            log::info!("Loading {} from: {}", PDFIUM_LIB_NAME, path.display());
            return unsafe {
                libloading::Library::new(&path)
                    .map_err(|e| format!("加载 {} 失败 ({}): {}", PDFIUM_LIB_NAME, path.display(), e))
            };
        }
    }
    unsafe {
        libloading::Library::new(PDFIUM_LIB_NAME).map_err(|e| {
            format!(
                "未找到 {}，请确认离线包中 tools/{} 完整存在: {}",
                PDFIUM_LIB_NAME, PDFIUM_LIB_NAME, e
            )
        })
    }
}

fn get_pdfium_funcs(lib: &libloading::Library) -> Result<PdfiumFuncs, String> {
    macro_rules! get_fn {
        ($name:expr, $ty:ty) => {
            unsafe {
                lib.get::<$ty>($name)
                    .map(|f| *f)
                    .map_err(|e| format!("无法获取函数 {}: {}", String::from_utf8_lossy($name), e))
            }
        };
    }
    let init_library_with_config = unsafe {
        lib.get::<FnInitLibraryWithConfig>(b"FPDF_InitLibraryWithConfig\0")
            .ok()
            .map(|f| *f)
    };
    #[cfg(target_os = "windows")]
    let render_page = unsafe {
        lib.get::<FnRenderPage>(b"FPDF_RenderPage\0").ok().map(|f| *f)
    };
    Ok(PdfiumFuncs {
        init_library: get_fn!(b"FPDF_InitLibrary\0", FnInitLibrary)?,
        init_library_with_config,
        _destroy_library: get_fn!(b"FPDF_DestroyLibrary\0", FnDestroyLibrary)?,
        load_mem_document: get_fn!(b"FPDF_LoadMemDocument\0", FnLoadMemDocument)?,
        get_page_count: get_fn!(b"FPDF_GetPageCount\0", FnGetPageCount)?,
        get_page_width_f: get_fn!(b"FPDF_GetPageWidthF\0", FnGetPageWidthF)?,
        get_page_height_f: get_fn!(b"FPDF_GetPageHeightF\0", FnGetPageHeightF)?,
        load_page: get_fn!(b"FPDF_LoadPage\0", FnLoadPage)?,
        #[cfg(target_os = "windows")]
        render_page,
        close_page: get_fn!(b"FPDF_ClosePage\0", FnClosePage)?,
        close_document: get_fn!(b"FPDF_CloseDocument\0", FnCloseDocument)?,
        get_last_error: get_fn!(b"FPDF_GetLastError\0", FnGetLastError)?,
        bitmap_create: get_fn!(b"FPDFBitmap_Create\0", FnBitmapCreate)?,
        bitmap_fill_rect: get_fn!(b"FPDFBitmap_FillRect\0", FnBitmapFillRect)?,
        render_page_bitmap: get_fn!(b"FPDF_RenderPageBitmap\0", FnRenderPageBitmap)?,
        bitmap_get_buffer: get_fn!(b"FPDFBitmap_GetBuffer\0", FnBitmapGetBuffer)?,
        bitmap_get_stride: get_fn!(b"FPDFBitmap_GetStride\0", FnBitmapGetStride)?,
        bitmap_destroy: get_fn!(b"FPDFBitmap_Destroy\0", FnBitmapDestroy)?,
    })
}

fn pdfium_err_desc(code: i32) -> &'static str {
    match code {
        FPDF_ERR_SUCCESS => "成功",
        FPDF_ERR_UNKNOWN => "未知错误",
        FPDF_ERR_FILE => "文件不存在或无法读取",
        FPDF_ERR_FORMAT => "PDF格式错误",
        FPDF_ERR_PASSWORD => "需要密码",
        FPDF_ERR_SECURITY => "安全限制",
        FPDF_ERR_PAGE => "页面错误",
        _ => "未知错误码",
    }
}

pub fn find_pdfium_dll() -> Option<PathBuf> {
    for p in candidate_pdfium_paths() {
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// 探测并实际验证 PDFium 动态库可加载、可初始化（--self-check 与启动检测用）
pub fn verify_pdfium_loadable() -> Result<String, String> {
    let found = find_pdfium_dll()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| PDFIUM_LIB_NAME.to_string());
    with_pdfium(|_| Ok(()))?;
    Ok(found)
}

/// 内部辅助：将已打开的 PDF 页面直接渲染为 RgbaImage（无 PNG 编解码开销）
fn render_page_to_rgba(
    funcs: &PdfiumFuncs,
    page: FPDF_PAGE,
    bmp_w: i32,
    bmp_h: i32,
    page_idx: i32,
) -> Result<image::RgbaImage, String> {
    if bmp_w <= 0 || bmp_h <= 0 {
        return Err(format!("第 {} 页渲染尺寸无效 ({}x{})", page_idx + 1, bmp_w, bmp_h));
    }

    let bitmap = unsafe { (funcs.bitmap_create)(bmp_w, bmp_h, 0) };
    if bitmap.is_null() {
        return Err(format!("创建位图失败 (第 {} 页, {}x{})", page_idx + 1, bmp_w, bmp_h));
    }

    unsafe { (funcs.bitmap_fill_rect)(bitmap, 0, 0, bmp_w, bmp_h, 0xFFFFFFFF) };
    unsafe {
        (funcs.render_page_bitmap)(bitmap, page, 0, 0, bmp_w, bmp_h, 0, FPDF_ANNOT);
    }

    let stride = unsafe { (funcs.bitmap_get_stride)(bitmap) };
    let buffer = unsafe { (funcs.bitmap_get_buffer)(bitmap) };

    let img = if !buffer.is_null() && stride > 0 {
        let row_len = (bmp_w as usize * 4).min(stride as usize);
        unsafe {
            let mut rgba = Vec::with_capacity(bmp_w as usize * bmp_h as usize * 4);
            for y in 0..bmp_h {
                let row_start = buffer.add(y as usize * stride as usize);
                let row = std::slice::from_raw_parts(row_start as *const u8, row_len);
                for x in 0..bmp_w as usize {
                    let b = row[x * 4];
                    let g = row[x * 4 + 1];
                    let r = row[x * 4 + 2];
                    rgba.push(r);
                    rgba.push(g);
                    rgba.push(b);
                    rgba.push(255);
                }
            }
            image::RgbaImage::from_raw(bmp_w as u32, bmp_h as u32, rgba)
                .unwrap_or_else(|| image::RgbaImage::new(bmp_w as u32, bmp_h as u32))
        }
    } else {
        image::RgbaImage::new(bmp_w as u32, bmp_h as u32)
    };

    unsafe { (funcs.bitmap_destroy)(bitmap) };
    Ok(img)
}

/// 直接渲染单页 PDF 到 DynamicImage（供 Linux/跨平台 OCR 零编解码使用）
#[allow(dead_code)]
pub fn render_pdf_page_to_dynamic_image(
    pdf_bytes: &[u8],
    page_index: u32,
    target_max_dim: u32,
    max_dpi: u32,
) -> Result<image::DynamicImage, String> {
    if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    let pdf_len = pdf_bytes.len();
    if pdf_len > i32::MAX as usize {
        return Err(format!("PDF 文件过大 ({} bytes)", pdf_len));
    }

    with_pdfium(|funcs| {
        let doc = unsafe {
            (funcs.load_mem_document)(pdf_bytes.as_ptr() as *const c_void, pdf_len as i32, ptr::null())
        };
        if doc.is_null() {
            let err = unsafe { (funcs.get_last_error)() };
            return Err(format!("PDFium 无法加载 PDF 文档 (错误: {})", pdfium_err_desc(err)));
        }
        let pc = unsafe { (funcs.get_page_count)(doc) };
        if pc <= 0 || page_index >= pc as u32 {
            unsafe { (funcs.close_document)(doc) };
            return Err(format!("页码超出范围: 请求第{}页，共{}页", page_index + 1, pc.max(0)));
        }

        let page = unsafe { (funcs.load_page)(doc, page_index as i32) };
        if page.is_null() {
            let err = unsafe { (funcs.get_last_error)() };
            unsafe { (funcs.close_document)(doc) };
            return Err(format!("无法加载第 {} 页 (错误: {})", page_index + 1, pdfium_err_desc(err)));
        }

        let page_w = unsafe { (funcs.get_page_width_f)(page) };
        let page_h = unsafe { (funcs.get_page_height_f)(page) };
        if page_w <= 0.0 || page_h <= 0.0 {
            unsafe { (funcs.close_page)(page) };
            unsafe { (funcs.close_document)(doc) };
            return Err(format!("第 {} 页尺寸无效", page_index + 1));
        }

        let longest_pt = page_w.max(page_h);
        let scale = (target_max_dim as f32 / longest_pt).min(max_dpi as f32 / 72.0);
        let bmp_w = ((page_w * scale).floor() as i32).max(1);
        let bmp_h = ((page_h * scale).floor() as i32).max(1);

        let rgba_res = render_page_to_rgba(funcs, page, bmp_w, bmp_h, page_index as i32);
        unsafe { (funcs.close_page)(page) };
        unsafe { (funcs.close_document)(doc) };
        rgba_res.map(image::DynamicImage::ImageRgba8)
    })
}

/// 逐页渲染 PDF 到 DynamicImage 列表（支持自适应 DPI，供 Linux render_and_ocr_pdf 使用）
#[allow(dead_code)]
pub fn render_pdf_pages_to_dynamic_images(
    pdf_bytes: &[u8],
    dpi: u32,
    min_render_px: u32,
) -> Result<Vec<(u32, image::DynamicImage, u32)>, String> {
    if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }
    let pdf_len = pdf_bytes.len();
    if pdf_len > i32::MAX as usize {
        return Err(format!("PDF 文件过大 ({} bytes)", pdf_len));
    }

    with_pdfium(|funcs| {
        let doc = unsafe {
            (funcs.load_mem_document)(pdf_bytes.as_ptr() as *const c_void, pdf_len as i32, ptr::null())
        };
        if doc.is_null() {
            let err = unsafe { (funcs.get_last_error)() };
            return Err(format!("PDFium 无法加载 PDF 文档 (错误: {})", pdfium_err_desc(err)));
        }
        let page_count = unsafe { (funcs.get_page_count)(doc) };
        if page_count <= 0 {
            let err = unsafe { (funcs.get_last_error)() };
            unsafe { (funcs.close_document)(doc) };
            return Err(format!("PDF 文档没有页面 (错误: {})", pdfium_err_desc(err)));
        }

        let mut out = Vec::with_capacity(page_count as usize);
        for page_idx in 0..page_count {
            if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
                unsafe { (funcs.close_document)(doc) };
                return Err("应用正在关闭".to_string());
            }
            let page = unsafe { (funcs.load_page)(doc, page_idx) };
            if page.is_null() {
                let err = unsafe { (funcs.get_last_error)() };
                unsafe { (funcs.close_document)(doc) };
                return Err(format!("无法加载第 {} 页 (错误: {})", page_idx + 1, pdfium_err_desc(err)));
            }
            let page_w = unsafe { (funcs.get_page_width_f)(page) };
            let page_h = unsafe { (funcs.get_page_height_f)(page) };
            if page_w <= 0.0 || page_h <= 0.0 {
                unsafe { (funcs.close_page)(page) };
                unsafe { (funcs.close_document)(doc) };
                return Err(format!("第 {} 页尺寸无效", page_idx + 1));
            }
            let longest_pt = page_w.max(page_h);
            let base_px = longest_pt * dpi as f32 / 72.0;
            let effective_dpi = if min_render_px == 0 || base_px >= min_render_px as f32 {
                dpi
            } else {
                let needed = (min_render_px as f32 * 72.0 / longest_pt).ceil() as u32;
                dpi.max(needed).min(1200)
            };
            let scale = effective_dpi as f32 / 72.0;
            let bmp_w = ((page_w * scale).round() as i32).max(1);
            let bmp_h = ((page_h * scale).round() as i32).max(1);

            let rgba = match render_page_to_rgba(funcs, page, bmp_w, bmp_h, page_idx) {
                Ok(img) => img,
                Err(e) => {
                    unsafe { (funcs.close_page)(page) };
                    unsafe { (funcs.close_document)(doc) };
                    return Err(e);
                }
            };
            unsafe { (funcs.close_page)(page) };
            out.push((page_idx as u32, image::DynamicImage::ImageRgba8(rgba), effective_dpi));
        }

        unsafe { (funcs.close_document)(doc) };
        Ok(out)
    })
}

pub struct RenderedImage {
    pub index: u32,
    pub image_data_url: String,
    pub width: u32,
    pub height: u32,
    pub render_dpi: u32,
}

/// 逐页渲染为白底 PNG dataURL。
/// `on_page`: 每页渲染完成后的回调 (已完成页数, 总页数)，供调用方上报进度
/// （兼容模式整页栅格化时 300dpi 渲染耗时明显，没有回调界面会静默数秒）。
pub fn render_pdf_to_images(
    pdf_bytes: &[u8],
    dpi: u32,
    on_page: Option<&dyn Fn(u32, u32)>,
) -> Result<Vec<RenderedImage>, String> {
    if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }

    let pdf_len = pdf_bytes.len();
    if pdf_len > i32::MAX as usize {
        return Err(format!("PDF 文件过大 ({} bytes)", pdf_len));
    }

    let (doc, page_count) = with_pdfium(|funcs| {
        let doc = unsafe {
            (funcs.load_mem_document)(
                pdf_bytes.as_ptr() as *const c_void,
                pdf_len as i32,
                ptr::null(),
            )
        };
        if doc.is_null() {
            let err = unsafe { (funcs.get_last_error)() };
            return Err(format!("PDFium 无法加载 PDF 文档 (错误: {})", pdfium_err_desc(err)));
        }
        let pc = unsafe { (funcs.get_page_count)(doc) };
        if pc <= 0 {
            let err = unsafe { (funcs.get_last_error)() };
            unsafe { (funcs.close_document)(doc) };
            return Err(format!("PDF 文档没有页面 (错误: {})", pdfium_err_desc(err)));
        }
        log::info!("PDFium render: loaded PDF, {} pages, {} bytes", pc, pdf_len);
        Ok((doc, pc))
    })?;

    let mut results = Vec::new();

    for page_idx in 0..page_count {
        if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
            with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) })?;
            return Err("应用正在关闭".to_string());
        }

        let rendered = with_pdfium(|funcs| {
            let page = unsafe { (funcs.load_page)(doc, page_idx) };
            if page.is_null() {
                let err = unsafe { (funcs.get_last_error)() };
                return Err(format!("无法加载第 {} 页 (错误: {})", page_idx + 1, pdfium_err_desc(err)));
            }

            let page_w = unsafe { (funcs.get_page_width_f)(page) };
            let page_h = unsafe { (funcs.get_page_height_f)(page) };
            if page_w <= 0.0 || page_h <= 0.0 {
                unsafe { (funcs.close_page)(page) };
                return Err(format!("第 {} 页尺寸无效 ({:.1}x{:.1})", page_idx + 1, page_w, page_h));
            }

            let scale = dpi as f32 / 72.0;
            let bmp_w = (page_w * scale).round() as i32;
            let bmp_h = (page_h * scale).round() as i32;
            if bmp_w <= 0 || bmp_h <= 0 {
                unsafe { (funcs.close_page)(page) };
                return Err(format!("第 {} 页渲染尺寸无效 ({}x{})", page_idx + 1, bmp_w, bmp_h));
            }

            let bitmap = unsafe { (funcs.bitmap_create)(bmp_w, bmp_h, 0) };
            if bitmap.is_null() {
                unsafe { (funcs.close_page)(page) };
                return Err(format!("创建位图失败 (第 {} 页, {}x{})", page_idx + 1, bmp_w, bmp_h));
            }

            unsafe { (funcs.bitmap_fill_rect)(bitmap, 0, 0, bmp_w, bmp_h, 0xFFFFFFFF) };

            unsafe {
                (funcs.render_page_bitmap)(
                    bitmap, page,
                    0, 0, bmp_w, bmp_h,
                    0,
                    FPDF_ANNOT,
                );
            }

            let stride = unsafe { (funcs.bitmap_get_stride)(bitmap) };
            let buffer = unsafe { (funcs.bitmap_get_buffer)(bitmap) };

            let mut png_data = Vec::new();
            if !buffer.is_null() && stride > 0 {
                let row_len = (bmp_w as usize * 4).min(stride as usize);
                let img = unsafe {
                    let mut rgba = Vec::with_capacity(bmp_w as usize * bmp_h as usize * 4);
                    for y in 0..bmp_h {
                        let row_start = buffer.add(y as usize * stride as usize);
                        let row = std::slice::from_raw_parts(row_start as *const u8, row_len);
                        for x in 0..bmp_w as usize {
                            let b = row[x * 4];
                            let g = row[x * 4 + 1];
                            let r = row[x * 4 + 2];
                            rgba.push(r);
                            rgba.push(g);
                            rgba.push(b);
                            rgba.push(255);
                        }
                    }
                    image::RgbaImage::from_raw(bmp_w as u32, bmp_h as u32, rgba)
                        .unwrap_or_else(|| image::RgbaImage::new(bmp_w as u32, bmp_h as u32))
                };

                let mut cursor = std::io::Cursor::new(&mut png_data);
                if img.write_to(&mut cursor, image::ImageFormat::Png).is_err() {
                    unsafe { (funcs.bitmap_destroy)(bitmap) };
                    unsafe { (funcs.close_page)(page) };
                    return Err(format!("PNG 编码失败 (第 {} 页)", page_idx + 1));
                }
            }

            unsafe { (funcs.bitmap_destroy)(bitmap) };
            unsafe { (funcs.close_page)(page) };

            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&png_data);
            let data_url = format!("data:image/png;base64,{}", b64);

            log::info!("PDFium rendered page {} ({}x{}) @ {}dpi", page_idx + 1, bmp_w, bmp_h, dpi);

            Ok(RenderedImage {
                index: page_idx as u32,
                image_data_url: data_url,
                width: bmp_w as u32,
                height: bmp_h as u32,
                render_dpi: dpi,
            })
        });

        match rendered {
            Ok(img) => {
                results.push(img);
                if let Some(cb) = on_page {
                    cb(page_idx as u32 + 1, page_count as u32);
                }
            }
            Err(e) => {
                log::warn!("PDFium render page {} failed: {}", page_idx + 1, e);
                let _ = with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) });
                return Err(e);
            }
        }
    }

    with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) })?;

    Ok(results)
}

#[cfg(target_os = "windows")]
pub fn pdfium_vector_print(
    pdf_bytes: &[u8],
    printer_name: &str,
    copies: u32,
    duplex: bool,
    collate: bool,
    color_mode: &str,
    paper_w_mm: f32,
    paper_h_mm: f32,
    progress_cb: Option<&dyn Fn(u32, u32)>,
) -> Result<crate::pdf_engine::PdfResult, String> {
    if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
        return Err("应用正在关闭".to_string());
    }

    let pdf_len = pdf_bytes.len();
    if pdf_len > i32::MAX as usize {
        return Err(format!("PDF 文件过大 ({} bytes)，PDFium 不支持超过 2GB", pdf_len));
    }

    let (doc, page_count) = with_pdfium(|funcs| {
        let doc = unsafe {
            (funcs.load_mem_document)(
                pdf_bytes.as_ptr() as *const c_void,
                pdf_len as i32,
                ptr::null(),
            )
        };
        if doc.is_null() {
            let err = unsafe { (funcs.get_last_error)() };
            return Err(format!("PDFium 无法加载 PDF 文档 (错误: {})", pdfium_err_desc(err)));
        }
        let pc = unsafe { (funcs.get_page_count)(doc) };
        if pc <= 0 {
            let err = unsafe { (funcs.get_last_error)() };
            unsafe { (funcs.close_document)(doc) };
            return Err(format!("PDF 文档没有页面 (错误: {})", pdfium_err_desc(err)));
        }
        log::info!("PDFium loaded PDF: {} pages, {} bytes", pc, pdf_len);
        Ok((doc, pc))
    })?;

    let printer_name_w: Vec<u16> = printer_name.encode_utf16().chain(std::iter::once(0)).collect();

    let mut base_devmode = match get_printer_default_devmode(printer_name) {
        Ok(dm) => {
            log::info!("Using printer default DEVMODE as base");
            Some(dm)
        }
        Err(e) => {
            log::warn!("Failed to get printer default DEVMODE ({}), using blank", e);
            None
        }
    };

    let dev_mode_buf = build_dev_mode(base_devmode.as_deref_mut(), copies, duplex, collate, color_mode, paper_w_mm, paper_h_mm)?;
    // 让驱动把改动合并进私有数据（尤其单/双面这类被驱动缓存的选项）
    let dev_mode_buf = merge_devmode_with_driver(printer_name, &dev_mode_buf);
    let dev_mode_ptr = dev_mode_buf.as_ptr() as *const DEVMODEW;

    let hdc = unsafe {
        CreateDCW(
            None,
            PCWSTR(printer_name_w.as_ptr()),
            None,
            Some(dev_mode_ptr),
        )
    };

    if hdc.is_invalid() {
        with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) })?;
        return Err(format!("无法打开打印机 DC: {}", printer_name));
    }

    let print_dc = hdc;

    unsafe { SetGraphicsMode(print_dc, GM_ADVANCED); }

    let printer_w = unsafe { GetDeviceCaps(print_dc, HORZRES) };
    let printer_h = unsafe { GetDeviceCaps(print_dc, VERTRES) };
    let printer_dpi = unsafe { GetDeviceCaps(print_dc, LOGPIXELSX) };
    log::info!("Printer DC: {}x{} px, {} DPI", printer_w, printer_h, printer_dpi);

    if printer_w <= 0 || printer_h <= 0 || printer_dpi <= 0 {
        unsafe { let _ = DeleteDC(print_dc); }
        with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) })?;
        return Err(format!(
            "打印机DC返回无效尺寸 ({}x{} px, {} DPI)，请检查打印机设置和纸张配置",
            printer_w, printer_h, printer_dpi
        ));
    }

    let doc_name_w: Vec<u16> = "发票酱".encode_utf16().chain(std::iter::once(0)).collect();
    let doc_info = DOCINFOW {
        cbSize: std::mem::size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(doc_name_w.as_ptr()),
        lpszOutput: PCWSTR::null(),
        lpszDatatype: PCWSTR::null(),
        fwType: 0,
    };

    let job_id = unsafe { StartDocW(print_dc, &doc_info) };
    if job_id <= 0 {
        unsafe { let _ = DeleteDC(print_dc); }
        with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) })?;
        return Err("StartDoc 失败".to_string());
    }

    let mut pages_printed = 0u32;
    let mut last_error = String::new();
    let mut aborted = false;

    for page_idx in 0..page_count {
        if crate::pdf_engine::SHUTTING_DOWN.load(Ordering::SeqCst) {
            aborted = true;
            last_error = "打印被中止".to_string();
            break;
        }

        if let Some(ref cb) = progress_cb {
            cb(page_idx as u32, page_count as u32);
        }

        let start_page_result = unsafe { StartPage(print_dc) };
        if start_page_result <= 0 {
            last_error = format!("StartPage 失败 (page {})", page_idx + 1);
            continue;
        }

        let render_result = with_pdfium(|funcs| {
            let page = unsafe { (funcs.load_page)(doc, page_idx) };
            if page.is_null() {
                let err = unsafe { (funcs.get_last_error)() };
                return Err(format!("无法加载第 {} 页 (错误: {})", page_idx + 1, pdfium_err_desc(err)));
            }

            let render_flags = FPDF_ANNOT | FPDF_PRINTING;

            let seh_result = match funcs.render_page {
                Some(render_page_fn) => unsafe {
                    SafeCallRenderPage(
                        render_page_fn,
                        print_dc.0 as *mut c_void,
                        page,
                        0, 0, printer_w, printer_h,
                        0,
                        render_flags,
                    )
                },
                None => 1,
            };

            if seh_result == 0 {
                unsafe { (funcs.close_page)(page); }
                return Ok(true);
            }

            log::warn!(
                "FPDF_RenderPage crashed (SEH code: {}), falling back to bitmap for page {}",
                seh_result, page_idx + 1
            );

            let page_w = unsafe { (funcs.get_page_width_f)(page) };
            let page_h = unsafe { (funcs.get_page_height_f)(page) };
            if page_w <= 0.0 || page_h <= 0.0 {
                unsafe { (funcs.close_page)(page); };
                return Err(format!("第 {} 页尺寸无效", page_idx + 1));
            }

            let scale = printer_dpi as f32 / 72.0;
            let bmp_w = (page_w * scale).round() as i32;
            let bmp_h = (page_h * scale).round() as i32;
            if bmp_w <= 0 || bmp_h <= 0 {
                unsafe { (funcs.close_page)(page); };
                return Err(format!("第 {} 页渲染尺寸无效", page_idx + 1));
            }

            let bitmap = unsafe { (funcs.bitmap_create)(bmp_w, bmp_h, 0) };
            if bitmap.is_null() {
                unsafe { (funcs.close_page)(page); };
                return Err(format!("创建位图失败 (第 {} 页)", page_idx + 1));
            }

            unsafe { (funcs.bitmap_fill_rect)(bitmap, 0, 0, bmp_w, bmp_h, 0xFFFFFFFF) };

            unsafe {
                (funcs.render_page_bitmap)(
                    bitmap, page,
                    0, 0, bmp_w, bmp_h,
                    0,
                    render_flags,
                );
            }

            let stride = unsafe { (funcs.bitmap_get_stride)(bitmap) };
            let buffer = unsafe { (funcs.bitmap_get_buffer)(bitmap) };

            if !buffer.is_null() && stride > 0 {
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bmp_w,
                        biHeight: -bmp_h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
                };

                unsafe {
                    StretchDIBits(
                        print_dc,
                        0, 0, printer_w, printer_h,
                        0, 0, bmp_w, bmp_h,
                        Some(buffer as *const c_void),
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
            }

            unsafe { (funcs.bitmap_destroy)(bitmap); }
            unsafe { (funcs.close_page)(page); }
            Ok(false)
        });

        match render_result {
            Ok(true) => pages_printed += 1,
            Ok(false) => {
                pages_printed += 1;
                if last_error.is_empty() {
                    last_error = "矢量渲染异常，已自动回退位图渲染".to_string();
                }
            }
            Err(e) => last_error = e,
        }

        unsafe { let _ = EndPage(print_dc); }
    }

    if aborted {
        unsafe { let _ = AbortDoc(print_dc); }
    } else {
        unsafe { let _ = EndDoc(print_dc); }
    }
    unsafe { let _ = DeleteDC(print_dc); }

    with_pdfium(|funcs| { unsafe { (funcs.close_document)(doc); } Ok(()) })?;

    if let Some(ref cb) = progress_cb {
        cb(page_count as u32, page_count as u32);
    }

    if pages_printed == 0 && !last_error.is_empty() {
        return Err(format!("打印失败: {}", last_error));
    }

    let mut msg = format!(
        "PDFium打印完成: {} 页 → {}",
        pages_printed, printer_name
    );
    if !last_error.is_empty() {
        msg.push_str(&format!(" (部分警告: {})", last_error));
    }

    Ok(crate::pdf_engine::PdfResult {
        success: true,
        message: msg,
        pdf_path: None,
        warnings: if last_error.is_empty() { None } else { Some(last_error) },
    })
}

#[cfg(target_os = "windows")]
fn get_printer_default_devmode(printer_name: &str) -> Result<Vec<u8>, String> {
    use windows::Win32::Graphics::Printing::{OpenPrinterW, ClosePrinter, DocumentPropertiesW, PRINTER_DEFAULTSW};
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::core::PWSTR;

    let printer_name_w: Vec<u16> = printer_name.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let defaults = PRINTER_DEFAULTSW {
            pDatatype: PWSTR::null(),
            pDevMode: std::ptr::null_mut(),
            DesiredAccess: windows::Win32::Graphics::Printing::PRINTER_ACCESS_USE,
        };
        let mut hprinter = HANDLE::default();

        OpenPrinterW(
            PCWSTR(printer_name_w.as_ptr()),
            &mut hprinter,
            Some(&defaults),
        )
        .map_err(|e| format!("无法打开打印机: {}", e))?;

        let null_hwnd = HWND::default();
        let dm_size = DocumentPropertiesW(
            null_hwnd,
            hprinter,
            PCWSTR(printer_name_w.as_ptr()),
            None,
            None,
            0,
        );
        if dm_size < 0 {
            let _ = ClosePrinter(hprinter);
            return Err(format!("DocumentPropertiesW 查询大小失败: {}", dm_size));
        }

        let dm_size = dm_size as usize;
        if dm_size < std::mem::size_of::<DEVMODEW>() {
            let _ = ClosePrinter(hprinter);
            return Err(format!("DEVMODE 大小异常: {} bytes", dm_size));
        }

        let mut dm_buf: Vec<u8> = vec![0u8; dm_size];
        let dm_ptr = dm_buf.as_mut_ptr() as *mut DEVMODEW;

        let result = DocumentPropertiesW(
            null_hwnd,
            hprinter,
            PCWSTR(printer_name_w.as_ptr()),
            Some(dm_ptr),
            None,
            DM_OUT_BUFFER.0 as u32,
        );
        let _ = ClosePrinter(hprinter);

        if result != 1 {
            return Err(format!("DocumentPropertiesW 获取默认设置失败: {}", result));
        }

        let dm_header = dm_buf.as_ptr() as *const DEVMODEW;
        let driver_extra = (*dm_header).dmDriverExtra as usize;
        log::info!(
            "Got default DEVMODE for printer: {} (total={} bytes, sizeof(DEVMODEW)={}, driverExtra={})",
            printer_name, dm_size, std::mem::size_of::<DEVMODEW>(), driver_extra
        );

        Ok(dm_buf)
    }
}

/// 把改好的 DEVMODE 交回驱动合并一次（DM_IN_BUFFER | DM_OUT_BUFFER）。
/// 部分驱动把双面等选项同时写进私有数据，只改 public 字段可能不生效；
/// 合并失败或缓冲区不足时继续使用原 buffer，不阻断打印。
#[cfg(target_os = "windows")]
fn merge_devmode_with_driver(printer_name: &str, buf: &[u8]) -> Vec<u8> {
    use windows::Win32::Graphics::Printing::{OpenPrinterW, ClosePrinter, DocumentPropertiesW, PRINTER_DEFAULTSW};
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::core::PWSTR;

    let printer_name_w: Vec<u16> = printer_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = buf.to_vec();

    unsafe {
        let defaults = PRINTER_DEFAULTSW {
            pDatatype: PWSTR::null(),
            pDevMode: std::ptr::null_mut(),
            DesiredAccess: windows::Win32::Graphics::Printing::PRINTER_ACCESS_USE,
        };
        let mut hprinter = HANDLE::default();
        if OpenPrinterW(PCWSTR(printer_name_w.as_ptr()), &mut hprinter, Some(&defaults)).is_err() {
            return out;
        }

        let need = DocumentPropertiesW(
            HWND::default(),
            hprinter,
            PCWSTR(printer_name_w.as_ptr()),
            None,
            None,
            0,
        );
        if need <= 0 {
            log::warn!("Cannot query DEVMODE size for driver merge ({}), skipped", need);
            let _ = ClosePrinter(hprinter);
            return out;
        }
        if need as usize > out.len() {
            log::warn!(
                "DEVMODE buffer too small for driver merge ({} < {}), skipped",
                out.len(), need
            );
            let _ = ClosePrinter(hprinter);
            return out;
        }

        let dm = out.as_mut_ptr() as *mut DEVMODEW;
        let result = DocumentPropertiesW(
            HWND::default(),
            hprinter,
            PCWSTR(printer_name_w.as_ptr()),
            Some(dm),
            Some(dm as *const DEVMODEW),
            (DM_IN_BUFFER.0 | DM_OUT_BUFFER.0) as u32,
        );
        let _ = ClosePrinter(hprinter);
        if result != 1 {
            log::warn!("Driver DEVMODE merge failed ({}), using raw buffer", result);
        }
    }

    out
}

#[cfg(target_os = "windows")]
fn build_dev_mode(
    base: Option<&mut [u8]>,
    copies: u32,
    duplex: bool,
    collate: bool,
    color_mode: &str,
    paper_w_mm: f32,
    paper_h_mm: f32,
) -> Result<Vec<u8>, String> {
    let mut buf = match base {
        Some(b) => b.to_vec(),
        None => {
            let mut buf = vec![0u8; std::mem::size_of::<DEVMODEW>()];
            let dm = buf.as_mut_ptr() as *mut DEVMODEW;
            unsafe {
                (*dm).dmSize = std::mem::size_of::<DEVMODEW>() as u16;
                (*dm).dmDriverExtra = 0;
            }
            buf
        }
    };

    let dm = buf.as_mut_ptr() as *mut DEVMODEW;
    unsafe {
        if paper_w_mm > paper_h_mm {
            (*dm).Anonymous1.Anonymous1.dmOrientation = DMORIENT_LANDSCAPE as i16;
        } else {
            (*dm).Anonymous1.Anonymous1.dmOrientation = DMORIENT_PORTRAIT as i16;
        }
        (*dm).dmFields |= DM_ORIENTATION;

        if copies > 1 {
            (*dm).Anonymous1.Anonymous1.dmCopies = copies as i16;
            (*dm).dmFields |= DM_COPIES;
            // 「逐份打印」此前只在浏览器兜底路径生效，静默打印完全没下发。
            // 只在开启时显式要求逐份；关闭时保留驱动默认，避免强行改成不逐份。
            if collate {
                (*dm).dmCollate = DMCOLLATE_TRUE;
                (*dm).dmFields |= DM_COLLATE;
            }
        }

        // 单面也必须显式下发：不设置时沿用驱动默认，不少机型默认双面，
        // 于是应用里关掉「双面打印」实际仍打双面（issue #63）。
        (*dm).dmDuplex = DEVMODE_DUPLEX(if duplex {
            DMDUP_VERTICAL.0
        } else {
            DMDUP_SIMPLEX.0
        });
        (*dm).dmFields |= DM_DUPLEX;

        match color_mode {
            "grayscale" | "monochrome" | "bw" => {
                (*dm).dmColor = DEVMODE_COLOR(DMCOLOR_MONOCHROME.0);
                (*dm).dmFields |= DM_COLOR;
            }
            _ => {
                (*dm).dmColor = DEVMODE_COLOR(DMCOLOR_COLOR.0);
                (*dm).dmFields |= DM_COLOR;
            }
        }

        if let Some(paper) = infer_paper_size(paper_w_mm, paper_h_mm) {
            (*dm).Anonymous1.Anonymous1.dmPaperSize = paper as i16;
            (*dm).dmFields |= DM_PAPERSIZE;
        } else {
            (*dm).Anonymous1.Anonymous1.dmPaperSize = DMPAPER_USER as i16;
            (*dm).Anonymous1.Anonymous1.dmPaperWidth = (paper_w_mm * 10.0) as i16;
            (*dm).Anonymous1.Anonymous1.dmPaperLength = (paper_h_mm * 10.0) as i16;
            (*dm).dmFields |= DM_PAPERSIZE | DM_PAPERWIDTH | DM_PAPERLENGTH;
        }
    }

    Ok(buf)
}

#[cfg(target_os = "windows")]
fn infer_paper_size(w: f32, h: f32) -> Option<u32> {
    let sizes: [(f32, f32, u32); 6] = [
        (210.0, 297.0, DMPAPER_A4),
        (148.0, 210.0, DMPAPER_A5),
        (105.0, 148.0, DMPAPER_A6),
        (297.0, 420.0, DMPAPER_A3),
        (216.0, 279.0, DMPAPER_LETTER),
        (216.0, 356.0, DMPAPER_LEGAL),
    ];
    for (sw, sh, paper) in &sizes {
        if (w - sw).abs() < 2.0 && (h - sh).abs() < 2.0 {
            return Some(*paper);
        }
        if (w - sh).abs() < 2.0 && (h - sw).abs() < 2.0 {
            return Some(*paper);
        }
    }
    None
}
