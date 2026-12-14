# 发票酱国产 Linux 纯离线适配指南（银河麒麟 / 统信 UOS / ARM64 + x86_64）

本文档说明基于 [erma0/fapiao-print](https://github.com/erma0/fapiao-print) 的国产化纯离线适配方案、双版本 WebKit2GTK 运行时动态窗口架构、多系统兼容性基线、构建方式与内网部署步骤。

## 一、为什么不直接使用原版 Tauri 2 打包？

原项目基于 **Tauri 2.x**（Linux 下编译期硬链接 `libwebkit2gtk-4.1` 与 `libsoup-3.0`），且原后端大量依赖 Windows 专用 API（WinRT `Windows.Data.Pdf`、Win32 GDI/Print Spooler、SumatraPDF、硬编码 `C:\Windows\Fonts\simhei.ttf`、在线下载组件与 GitHub 更新检查）。

在国产政企内网环境下存在跨代系统并存的现实问题：
- **统信 UOS V20（1043 / 1050 / 1060 / 1070）**：Debian 10 基线，`glibc 2.28` + GCC 8.3（`GLIBCXX_3.4.25`），预装 `libwebkit2gtk-4.0.so.37`；
- **银河麒麟 V10 / V10 SP1（飞腾 D3000 / 鲲鹏 / 海光 / 兆芯）**：Ubuntu 20.04 基线，`glibc 2.31` + GCC 9.3（`GLIBCXX_3.4.28`），预装 `libwebkit2gtk-4.0.so.37`；
- **银河麒麟 V11 / OpenKylin 2.0 / Deepin 23 / Ubuntu 22–24 / Debian 12**：`glibc 2.35–2.39`，预装 `libwebkit2gtk-4.1.so.0`；
- 政企内网终端**完全断网、无法 `apt install` 安装任何依赖**，且许多精简镜像未预装 `zenity` / `kdialog`。

## 二、国产化零依赖原生窗口离线架构

本次适配在**完整保留原 Windows / Tauri 2 能力**的前提下，构建了统一的**国产化离线独立版 (`ticketchan-kylin`)**：

| 模块 | 原 Windows 版实现 | 国产 Linux 纯离线版（ARM64 + x86_64） |
| --- | --- | --- |
| 桌面窗口外壳 | Tauri 2 (WebView2 / 硬链接 WebKit2GTK 4.1) | **运行时 `dlopen` 动态适配 `libgtk-3.so.0` + `libwebkit2gtk-4.1.so.0` / `libwebkit2gtk-4.0.so.37`**，双击直接弹出独立原生桌面窗口（零编译期 GUI 依赖、无需打开外部浏览器；默认禁用 WebKit 硬件合成与 DMABUF 防止飞腾/景嘉微/UOS 显卡白屏黑屏；无 WebKit 环境自动回退桌面浏览器） |
| 文件/保存对话框 | `tauri-plugin-dialog` | **进程内原生 GTK3 `GtkFileChooserDialog`**（无需 `zenity`/`kdialog` 也能返回真实磁盘路径，完整支持批量重命名与列表记忆；回退浏览器模式再依次尝试 `zenity`/`kdialog`/`yad` 与浏览器上传下载） |
| ABI 基线 | Windows 10+ | **Debian 10 (`glibc 2.28` + GCC 8.3 `GLIBCXX_3.4.25`)**，向下全覆盖 UOS 1043–1070、银河麒麟 V10–V11、OpenKylin、Debian 10+、Ubuntu 20+ |
| 前端与老内核兼容 | 独立目录 | **编译期静态内嵌进主程序**，注入 `tauri-bridge.js`；清理现代 CSS `inset`/`color-mix` 与 JS `flat`/`flatMap` 兼容，保证 UOS 1043（WebKitGTK 2.24/2.26）正常渲染；固定优先本地端口段（18960..18970）保证重启后 `localStorage` 偏好设置持久保留 |
| PDF 渲染 | WinRT + 在线下载 `pdfium.dll` | **离线内置 `tools/libpdfium.so`（arm64 / x64）**，修复 ARM64 C ABI 并通过 `FPDF_InitLibraryWithConfig` 加载离线字体目录 |
| 打印体系 | Win32 GDI / SumatraPDF / ShellExecute | **Linux 原生 CUPS (`lp`/`lpstat`) 静默直打**（显式下发单/双面、份数、逐份、黑白/彩色、纸张规格，兼容 `zh_CN.UTF-8`）+ `xdg-open` 阅读器模式 + 老打印机兼容 300dpi 栅格化 |
| 中文字体 | 硬编码 `C:\Windows\Fonts\simhei.ttf` | **离线内置开源中文字体 (`fonts/cjk.ttc`) + 系统字体 + `fc-match` 动态回退**，完整支持 `.ttf/.otf/.ttc`；OFD SVG 渲染增补国产字体回退链 |
| 离线 OCR | PP-OCRv6 (MNN) | 源码静态编译通用 `libMNN.a`（ARM64 通用 ARMv8/NEON 禁用 ARM82/i8mm/SME2；x86_64 通用 SSE 禁用 AVX2/AVX512，兼容老款兆芯/海光与全系飞腾/鲲鹏），内置 `models/` 离线模型 |
| 内网静默 | 启动联网检查 GitHub 更新 | **彻底关闭所有外网请求**，移除 `ureq`/`openssl-sys` 依赖（无 `libssl.so` 版本冲突） |

## 三、离线包结构与内网使用

全量 CI 产出 **4 个纯离线压缩包**（文件名全 ASCII）：
- **ARM64（飞腾 D3000/D2000/FT-2000、鲲鹏）**：
  - `TicketChan_<版本>_linux_arm64_offline.tar.gz`（轻量版）
  - `TicketChan_<版本>_linux_arm64_ocr_offline.tar.gz`（OCR 完整版）
- **x86_64（海光、兆芯、Intel/AMD 通用 Linux）**：
  - `TicketChan_<版本>_linux_x64_offline.tar.gz`（轻量版）
  - `TicketChan_<版本>_linux_x64_ocr_offline.tar.gz`（OCR 完整版）

解压后的目录结构（**无需 root / 无需 `apt install`**）：

```text
TicketChan_<版本>_linux_<arm64|x64>[_ocr]_offline/
├── ticketchan-kylin            # 主程序（glibc <= 2.28，GLIBCXX <= 3.4.25，无硬链接 GUI/TLS 库）
├── 启动发票酱.sh                # 一键启动（默认弹出原生桌面窗口）
├── 启动发票酱-浏览器模式.sh      # 备用：强制通过桌面浏览器打开
├── 安装桌面快捷方式.sh           # 免 root 创建桌面与开始菜单图标
├── 环境自检.sh                  # 一键自检 WebKit2GTK / PDFium / 字体 / 打印机 / OCR
├── icon.png                    # 应用图标
├── tools/libpdfium.so          # 离线 PDFium 渲染库
├── fonts/cjk.ttc               # 离线开源中文字体（文泉驿微米黑）
├── models/                     # （仅 OCR 版）PP-OCRv6 离线识别模型
└── 使用说明-国产Linux离线版.txt
```

在银河麒麟 / 统信 UOS 上：
1. 拷入对应架构的离线包并解压：`tar -xzf TicketChan_*_linux_*_offline.tar.gz`
2. （可选）校验运行环境：`./环境自检.sh` 或 `./启动发票酱.sh --self-check`
3. 安装快捷方式：`./安装桌面快捷方式.sh`，之后双击桌面 **「发票酱」** 即可直接弹出独立应用窗口！
4. 内网共享服务模式：`./启动发票酱.sh --bind 0.0.0.0 --port 18080 --no-browser`

## 四、构建方式

### 方式 1：GitHub Actions 双架构一键产出全部 4 个离线包（推荐）

推送到 `master`、手动触发 **Build Domestic Linux Offline (ARM64 + x86_64)** 或推送 `linux-v*` tag：
- 两个原生 Runner 并行构建：`ubuntu-24.04-arm` (ARM64) 与 `ubuntu-24.04` (x86_64)；
- 全程在 `debian:10` Docker 容器（`glibc 2.28` + GCC 8.3 `GLIBCXX_3.4.25`）内编译轻量版与 OCR 版；
- 自动运行 `scripts/verify-elf-kylin.py --max-glibc 2.28 --max-glibcxx 3.4.25` 与纯净 Debian 10 容器内 `--self-check` 冒烟测试；
- 推送 `linux-v*` tag 时自动汇总全部 4 个 `.tar.gz` 发布到 GitHub Releases。

### 方式 2：在 Linux / Docker (Debian 10) 中本地构建

```bash
docker run --rm -v "$PWD:/work" debian:10 bash /work/scripts/ci-debian10-build.sh
```

### 方式 3：在 Windows 本机直接交叉编译 ARM64 轻量版

```bash
python scripts/build-kylin-arm64-cross.py
```
