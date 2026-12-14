# 发票酱国产化离线适配指南（飞腾 D3000 / 银河麒麟 V10 SP1）

本文档说明基于 [erma0/fapiao-print](https://github.com/erma0/fapiao-print) 的国产化纯离线适配方案、架构选型、构建方式与内网部署步骤。

## 一、为什么不直接使用原版 Tauri 2 打包？

原项目基于 **Tauri 2.x**（Linux 下硬依赖 `libwebkit2gtk-4.1` 与 `libsoup-3.0`）且原后端大量依赖 Windows 专用 API（WinRT `Windows.Data.Pdf`、Win32 GDI/Print Spooler、SumatraPDF、硬编码 `C:\Windows\Fonts\simhei.ttf`、在线下载组件与 GitHub 更新检查）。

在 **飞腾 D3000 + 银河麒麟桌面操作系统 V10 SP1 (`aarch64`)** 环境下：
- 系统底层为 **`glibc 2.31` + GCC 9.3 (`GLIBCXX_3.4.28`)**；
- 官方源中**没有 `libwebkit2gtk-4.1`**，且政企内网终端**禁止/无法联网安装任何系统依赖**。

## 二、国产化零依赖离线架构

本次适配在**完整保留原 Windows / Tauri 2 能力**的前提下，新增了零 GUI 库依赖的**国产化离线独立版 (`ticketchan-kylin`)**：

| 模块 | 原 Windows 版实现 | 国产化离线版（麒麟 V10 SP1 / ARM64） |
| --- | --- | --- |
| 运行外壳 | Tauri 2 (WebView2 / WebKit2GTK 4.1) | **纯 Rust 本地回环服务 + 自动拉起系统自带浏览器 `--app` 独立无边框应用窗口**（优先奇安信 / 360 / 统信 / Chromium，零 GTK / WebKit / OpenSSL 依赖） |
| 前端资源 | 独立目录 | **编译期静态内嵌进主程序**，并自动注入 `tauri-bridge.js` 完整兼容原前端 IPC/SSE/拖放 |
| PDF 渲染 | WinRT + 在线下载 `pdfium.dll` | **离线内置 `tools/libpdfium.so` (arm64, glibc 2.17+)**，修复 ARM64 C ABI 并通过 `FPDF_InitLibraryWithConfig` 加载离线字体目录 |
| 打印体系 | Win32 GDI / SumatraPDF / ShellExecute | **Linux 原生 CUPS (`lp`/`lpstat`) 静默直打**（显式下发单/双面、份数、逐份、黑白/彩色、纸张规格，兼容 `zh_CN.UTF-8`）+ `xdg-open` 阅读器模式 + 老打印机兼容 300dpi 栅格化 |
| 中文字体 | 硬编码 `C:\Windows\Fonts\simhei.ttf` | **离线内置开源中文字体 (`fonts/cjk.ttc`) + 麒麟系统字体 + `fc-match` 动态回退**，完整支持 `.ttf/.otf/.ttc` 字体集；OFD SVG 渲染增补文泉驿/思源/方正/文鼎字体回退链 |
| 文件选择 | `tauri-plugin-dialog` | 优先调用麒麟桌面原生 `zenity` / `kdialog` / `yad` 返回**真实磁盘路径**（批量重命名与列表记忆全支持），无图形对话框时自动回退浏览器上传/下载 |
| 离线 OCR | PP-OCRv6 (MNN) | 复用内置 `models/` 离线模型，支持通过 PDFium 直接渲染 PDF 页面送入 MNN 推理 |
| 内网静默 | 启动联网检查 GitHub 更新 | **彻底关闭所有外网请求**，移除 `ureq`/`openssl-sys` 依赖（避免 `libssl.so.1.1`/`libssl.so.3` 冲突） |

## 三、离线包结构与内网使用

解压后的目录结构（**无需 root / 无需 `apt install`**）：

```text
TicketChan_<版本>_kylin_arm64[_ocr]_offline/
├── ticketchan-kylin          # ARM64 主程序（仅依赖基础 libc/libm/libdl/libpthread，glibc <= 2.31）
├── 启动发票酱.sh              # 一键启动脚本
├── 安装桌面快捷方式.sh         # 免 root 创建桌面与开始菜单图标
├── 环境自检.sh                # 一键自检 PDFium / 字体 / 打印机 / 浏览器 / OCR
├── icon.png                  # 应用图标
├── tools/libpdfium.so        # 离线 ARM64 PDFium 渲染库
├── fonts/cjk.ttc             # 离线开源中文字体（文泉驿微米黑）
├── models/                   # （仅 OCR 版）PP-OCRv6 离线识别模型
└── 使用说明-银河麒麟.txt
```

在飞腾 D3000 银河麒麟 V10 SP1 上：
1. 拷入离线包并解压：`tar -xzf TicketChan_*_kylin_arm64*_offline.tar.gz`
2. （可选）校验运行环境：`./环境自检.sh` 或 `./启动发票酱.sh --self-check`
3. 安装快捷方式：`./安装桌面快捷方式.sh`，之后双击桌面 **「发票酱」** 即可运行。
4. 内网共享服务模式：`./启动发票酱.sh --bind 0.0.0.0 --port 18080 --no-browser`

## 四、构建方式

### 方式 1：GitHub Actions 一键产出「轻量版 + OCR 版」（推荐）

推送代码到 GitHub 后，进入 **Actions → Build Kylin V10 SP1 ARM64 Offline → Run workflow**（或推送 `v*` tag）：
- 使用 GitHub 免费原生 ARM64 Runner (`ubuntu-24.04-arm`) + `ubuntu:20.04` 容器；
- 编译底座与银河麒麟 V10 SP1 完全一致（**glibc 2.31 + GCC 9.3 `GLIBCXX_3.4.28`**）；
- OCR 版默认开启 `ocr-from-source` 在容器内基于 GCC 9.3 原生编译 MNN，确保无高版本 `GLIBCXX` 符号报错；
- 自动运行 `scripts/verify-elf-kylin.py` 校验 ELF 架构与符号版本，并在 Ubuntu 20.04 arm64 中执行 `--self-check` 冒烟测试；
- 产出两个纯离线压缩包：
  - `TicketChan_<版本>_kylin_arm64_offline.tar.gz`（轻量版，约 15–20 MB）
  - `TicketChan_<版本>_kylin_arm64_ocr_offline.tar.gz`（OCR 完整版，约 35–45 MB）

### 方式 2：在 Windows 本机直接交叉编译轻量版

```bash
python scripts/build-kylin-arm64-cross.py
```

自动通过便携 Zig (`aarch64-linux-gnu.2.28`) 交叉编译主程序、拉取 `libpdfium.so` (arm64) 与开源中文字体、校验 ELF ABI，并在 `dist/` 生成 `TicketChan_<版本>_kylin_arm64_offline.tar.gz`。

### 方式 3：在银河麒麟实机或 ARM64 Ubuntu 20.04 Docker 中原生编译

```bash
# 全量构建（轻量版 + OCR 版）
bash scripts/build-kylin-linux.sh all

# 仅构建轻量版 / 仅构建 OCR 版
bash scripts/build-kylin-linux.sh light
bash scripts/build-kylin-linux.sh ocr
```
