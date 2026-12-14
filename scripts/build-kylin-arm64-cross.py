#!/usr/bin/env python3
"""
从 Windows / Linux x64 交叉编译并打包 飞腾 D3000 + 银河麒麟 V10 SP1 (aarch64, glibc <= 2.31)
纯离线轻量版 (.tar.gz)，全过程自动校验 ELF 架构与 GLIBC 符号上限，并强制 Unix LF 换行与 0755 权限。

说明：
- 轻量版纯 Rust 零 C/C++ 系统库依赖，可通过 Zig (glibc 2.28 target) 直接从 Windows 交叉编译为 aarch64 Linux ELF！
- OCR 版含 C++ MNN 推理库，推荐通过 `.github/workflows/build-kylin-arm64.yml`（GitHub 原生 ARM64 + Ubuntu 20.04 容器）
  或 `scripts/build-kylin-linux.sh ocr` 在 ARM64 Linux / 麒麟实机原生编译。
"""

import io
import json
import os
import shutil
import stat
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PKG = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
VERSION = PKG["version"]
DIST_DIR = ROOT / "dist"
CACHE_DIR = ROOT / ".kylin-build-cache"

PDFIUM_URLS = [
    "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7834/pdfium-linux-arm64.tgz",
    "https://gh-proxy.com/https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7834/pdfium-linux-arm64.tgz",
]

# 紧凑开源中文字体（WenQuanYi Micro Hei, ~5MB, Apache-2.0 / GPL+FE，保证极简无系统字体的内网环境正常显示页脚/水印）
FONT_URLS = [
    "https://raw.githubusercontent.com/anthonyfok/fonts-wqy-microhei/master/wqy-microhei.ttc",
    "https://gh-proxy.com/https://raw.githubusercontent.com/anthonyfok/fonts-wqy-microhei/master/wqy-microhei.ttc",
]


def run(cmd, env=None, cwd=ROOT):
    print(f"\n▶ {' '.join(str(c) for c in cmd)}")
    subprocess.run(cmd, cwd=cwd, env=env, check=True)


def download_with_fallback(urls, dest: Path, label: str):
    if dest.exists() and dest.stat().st_size > 1024:
        print(f"✓ 复用缓存 {label}: {dest} ({dest.stat().st_size / 1024 / 1024:.1f} MB)")
        return
    dest.parent.mkdir(parents=True, exist_ok=True)
    last_err = None
    for url in urls:
        print(f"▶ 下载 {label}: {url}")
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "ticketchan-kylin-builder/1.0"})
            with urllib.request.urlopen(req, timeout=180) as resp:
                data = resp.read()
            tmp = dest.with_suffix(dest.suffix + ".part")
            tmp.write_bytes(data)
            tmp.replace(dest)
            print(f"✓ 已下载 {label} ({len(data) / 1024 / 1024:.1f} MB)")
            return
        except Exception as e:
            last_err = e
            print(f"  ⚠ 下载失败: {e}")
    raise RuntimeError(f"无法下载 {label}: {last_err}")


def ensure_zig() -> Path:
    env_zig = os.environ.get("ZIG_BIN")
    if env_zig and Path(env_zig).is_file():
        return Path(env_zig)
    found = shutil.which("zig")
    if found:
        return Path(found)

    # 尝试使用缓存中的便携版 Zig
    zig_dir = CACHE_DIR / "zig"
    exe_name = "zig.exe" if os.name == "nt" else "zig"
    for cand in zig_dir.rglob(exe_name):
        if cand.is_file():
            return cand

    # 优先通过官方 ziglang PyPI 镜像或 ziglang.org 下载便携 Zig（不污染全局系统）
    if os.name == "nt":
        zig_ver = "0.14.0"
        archive = CACHE_DIR / f"zig-windows-x86_64-{zig_ver}.zip"
        urls = [
            f"https://ziglang.org/download/{zig_ver}/zig-windows-x86_64-{zig_ver}.zip",
            f"https://mirrors.tuna.tsinghua.edu.cn/zig/zig-windows-x86_64-{zig_ver}.zip",
        ]
        download_with_fallback(urls, archive, f"Zig {zig_ver} (交叉编译链接器)")
        if zig_dir.exists():
            shutil.rmtree(zig_dir)
        zig_dir.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(archive, "r") as zf:
            zf.extractall(zig_dir)
        for cand in zig_dir.rglob("zig.exe"):
            if cand.is_file():
                return cand
        raise RuntimeError("解压 Zig 后未找到 zig.exe")
    else:
        raise RuntimeError("请安装 zig 或设置环境变量 ZIG_BIN=/path/to/zig")


def ensure_rust_target():
    out = subprocess.check_output(["rustup", "target", "list", "--installed"], text=True)
    if "aarch64-unknown-linux-gnu" not in out:
        run(["rustup", "target", "add", "aarch64-unknown-linux-gnu"])
    else:
        print("✓ Rust target aarch64-unknown-linux-gnu 已就绪")


def make_zig_linker_wrapper(zig_exe: Path) -> Path:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    # 独立 Python 过滤包装器：剔除 rustc 传给 GNU ld 但 Zig 0.14 不识别的
    # `--fix-cortex-a53-843419`（含 @response_file 内联参数），锁定 glibc 2.28（严格 <= 麒麟 V10 SP1 2.31）
    py_helper = CACHE_DIR / "zig-aarch64-linker.py"
    py_helper.write_text(
        f"""import os, subprocess, sys, tempfile
ZIG = {str(zig_exe)!r}
DROP_FLAGS = {{"-Wl,--fix-cortex-a53-843419", "--fix-cortex-a53-843419"}}

def clean_token(tok: str) -> str | None:
    if tok in DROP_FLAGS:
        return None
    if tok.startswith("-Wl,"):
        parts = [p for p in tok[4:].split(",") if p != "--fix-cortex-a53-843419"]
        return "-Wl," + ",".join(parts) if parts else None
    return tok

out_args = []
tmp_files = []
try:
    for arg in sys.argv[1:]:
        if arg.startswith("@") and os.path.isfile(arg[1:]):
            raw = open(arg[1:], "r", encoding="utf-8", errors="surrogateescape").read()
            lines = []
            for line in raw.splitlines():
                t = clean_token(line.strip())
                if t is not None:
                    lines.append(t)
            tf = tempfile.NamedTemporaryFile("w", delete=False, suffix=".rsp", encoding="utf-8")
            tf.write("\\n".join(lines) + "\\n")
            tf.close()
            tmp_files.append(tf.name)
            out_args.append("@" + tf.name)
        else:
            t = clean_token(arg)
            if t is not None:
                out_args.append(t)
    rc = subprocess.call([ZIG, "cc", "-target", "aarch64-linux-gnu.2.28", *out_args])
    sys.exit(rc)
finally:
    for f in tmp_files:
        try:
            os.unlink(f)
        except OSError:
            pass
""",
        encoding="utf-8",
    )

    if os.name == "nt":
        wrapper = CACHE_DIR / "zig-aarch64-linker.cmd"
        wrapper.write_text(
            f'@echo off\r\n"{sys.executable}" "{py_helper}" %*\r\n',
            encoding="ascii",
        )
        return wrapper
    else:
        wrapper = CACHE_DIR / "zig-aarch64-linker.sh"
        wrapper.write_text(
            f'#!/usr/bin/env sh\nexec "{sys.executable}" "{py_helper}" "$@"\n',
            encoding="utf-8",
        )
        wrapper.chmod(0o755)
        return wrapper


def ensure_pdfium_arm64() -> Path:
    so_path = CACHE_DIR / "libpdfium-arm64.so"
    if so_path.exists() and so_path.stat().st_size > 1_000_000:
        print(f"✓ 复用缓存 libpdfium.so (arm64): {so_path.stat().st_size / 1024 / 1024:.1f} MB")
        return so_path
    tgz = CACHE_DIR / "pdfium-linux-arm64.tgz"
    download_with_fallback(PDFIUM_URLS, tgz, "PDFium Linux ARM64")
    with tarfile.open(tgz, "r:gz") as tf:
        for member in tf.getmembers():
            if member.isfile() and Path(member.name).name == "libpdfium.so":
                f = tf.extractfile(member)
                if f is not None:
                    so_path.write_bytes(f.read())
                    print(f"✓ 已提取 libpdfium.so ({so_path.stat().st_size / 1024 / 1024:.1f} MB)")
                    return so_path
    raise RuntimeError("pdfium-linux-arm64.tgz 中未找到 libpdfium.so")


def ensure_cjk_font() -> Path | None:
    env_font = os.environ.get("CJK_FONT")
    if env_font and Path(env_font).is_file():
        return Path(env_font)
    font_path = CACHE_DIR / "wqy-microhei.ttc"
    try:
        download_with_fallback(FONT_URLS, font_path, "开源中文字体 wqy-microhei.ttc")
        return font_path
    except Exception as e:
        print(f"⚠ 未能下载内置字体（将回退使用麒麟系统字体）: {e}")
        return None


def add_bytes(tf: tarfile.TarFile, arcname: str, data: bytes, mode: int = 0o644):
    ti = tarfile.TarInfo(name=arcname)
    ti.size = len(data)
    ti.mode = mode
    ti.uid = 0
    ti.gid = 0
    ti.uname = "root"
    ti.gname = "root"
    tf.addfile(ti, io.BytesIO(data))


def add_text_lf(tf: tarfile.TarFile, arcname: str, text: str, mode: int = 0o644):
    lf_bytes = text.replace("\r\n", "\n").encode("utf-8")
    add_bytes(tf, arcname, lf_bytes, mode=mode)


def package_tarball(bin_path: Path, pdfium_so: Path, font_path: Path | None) -> Path:
    DIST_DIR.mkdir(parents=True, exist_ok=True)
    pkg_name = f"TicketChan_{VERSION}_kylin_arm64_offline"
    tar_path = DIST_DIR / f"{pkg_name}.tar.gz"

    start_sh = """#!/usr/bin/env bash
DIR="$(cd "$(dirname "$0")" && pwd)"
export LD_LIBRARY_PATH="$DIR/tools:$DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$DIR/ticketchan-kylin" "$@"
"""

    check_sh = """#!/usr/bin/env bash
DIR="$(cd "$(dirname "$0")" && pwd)"
export LD_LIBRARY_PATH="$DIR/tools:$DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
"$DIR/ticketchan-kylin" --self-check
echo ""
read -rp "按回车键退出..." _ 2>/dev/null || true
"""

    desktop_install_sh = """#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
DESKTOP_CONTENT="[Desktop Entry]
Version=1.0
Type=Application
Name=发票酱
Name[zh_CN]=发票酱
Comment=电子发票批量排版与离线打印工具（国产化离线版）
Exec=\\"${DIR}/启动发票酱.sh\\"
Icon=${DIR}/icon.png
Terminal=false
Categories=Office;Utility;
StartupWMClass=ticketchan
"

mkdir -p "$HOME/.local/share/applications"
APP_FILE="$HOME/.local/share/applications/ticketchan-kylin.desktop"
printf '%s' "$DESKTOP_CONTENT" > "$APP_FILE"
chmod +x "$APP_FILE"
echo "✓ 已写入应用菜单: $APP_FILE"

for d in "$HOME/桌面" "$HOME/Desktop"; do
  if [ -d "$d" ]; then
    DESK_FILE="$d/发票酱.desktop"
    printf '%s' "$DESKTOP_CONTENT" > "$DESK_FILE"
    chmod +x "$DESK_FILE"
    gio set "$DESK_FILE" metadata::trusted true 2>/dev/null || true
    echo "✓ 已创建桌面快捷方式: $DESK_FILE"
  fi
done
echo "完成！现在可以直接双击桌面「发票酱」图标运行。"
"""

    readme_txt = f"""发票酱 v{VERSION} — 银河麒麟 V10 SP1 (飞腾 D3000 / ARM64) 纯离线轻量版
============================================================

一、特点
- 零系统依赖安装：基于 glibc <= 2.28 构建，不依赖 libwebkit2gtk-4.1、不依赖 apt 联网安装，内网解压即用。
- 完整内置组件：已内置 PDFium 渲染库 (tools/libpdfium.so) 与开源中文字体，支持 PDF/OFD/XML/图片排版、矢量直通、老打印机兼容栅格化、系统 CUPS 静默打印。
- 轻量版说明：电子发票 PDF/OFD/XML 无需 OCR 即可毫秒级直提金额与销方信息；若需对纯图片/扫描件离线 OCR 识别，请使用 OCR 离线版（可通过本仓库 GitHub Actions 一键构建）。

二、使用方法（免管理员权限）
1. 将本压缩包完整解压到任意目录（例如 ~/发票酱），请勿仅单独复制主程序文件。
2. 首次使用建议先运行「安装桌面快捷方式.sh」，随后双击桌面「发票酱」图标即可启动；
   或直接在终端执行：./启动发票酱.sh
3. 启动后自动调用系统自带浏览器（奇安信 / 360 / Chromium）以独立应用窗口打开；关闭窗口后后台程序自动退出。

三、内网高级用法
- 离线环境自检（验证 PDFium / 字体 / 打印机 / 浏览器）：
    ./启动发票酱.sh --self-check
- 作为内网共享打印服务常驻运行：
    ./启动发票酱.sh --bind 0.0.0.0 --port 18080 --no-browser
- 手动指定浏览器：
    TICKETCHAN_BROWSER=/usr/bin/qaxbrowser-safe ./启动发票酱.sh
"""

    with tarfile.open(tar_path, "w:gz", compresslevel=9) as tf:
        add_bytes(tf, f"{pkg_name}/ticketchan-kylin", bin_path.read_bytes(), mode=0o755)
        add_bytes(tf, f"{pkg_name}/tools/libpdfium.so", pdfium_so.read_bytes(), mode=0o755)
        add_bytes(
            tf,
            f"{pkg_name}/icon.png",
            (ROOT / "src-tauri" / "icons" / "128x128.png").read_bytes(),
            mode=0o644,
        )
        if font_path and font_path.is_file():
            ext = font_path.suffix.lstrip(".")
            add_bytes(tf, f"{pkg_name}/fonts/cjk.{ext}", font_path.read_bytes(), mode=0o644)
        add_text_lf(tf, f"{pkg_name}/启动发票酱.sh", start_sh, mode=0o755)
        add_text_lf(tf, f"{pkg_name}/环境自检.sh", check_sh, mode=0o755)
        add_text_lf(tf, f"{pkg_name}/安装桌面快捷方式.sh", desktop_install_sh, mode=0o755)
        add_text_lf(tf, f"{pkg_name}/使用说明-银河麒麟.txt", readme_txt, mode=0o644)

    print(f"\n✅ 已生成飞腾 ARM64 离线包: {tar_path} ({tar_path.stat().st_size / 1024 / 1024:.1f} MB)")
    return tar_path


def main():
    print("=" * 60)
    print(f"  发票酱 v{VERSION} — 飞腾 ARM64 (麒麟 V10 SP1) 交叉编译打包")
    print("=" * 60)

    ensure_rust_target()
    zig_exe = ensure_zig()
    print(f"✓ Zig 路径: {zig_exe}")
    linker = make_zig_linker_wrapper(zig_exe)

    env = os.environ.copy()
    env["CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER"] = str(linker)
    # 避免 Zig 缓存路径包含非 ASCII 字符
    env["ZIG_GLOBAL_CACHE_DIR"] = str(CACHE_DIR / "zig-cache")
    env["ZIG_LOCAL_CACHE_DIR"] = str(CACHE_DIR / "zig-local-cache")

    run(
        [
            "cargo",
            "build",
            "--manifest-path",
            str(ROOT / "src-tauri" / "Cargo.toml"),
            "--release",
            "--target",
            "aarch64-unknown-linux-gnu",
            "--no-default-features",
            "--features",
            "standalone",
            "--bin",
            "ticketchan-kylin",
        ],
        env=env,
    )

    bin_path = (
        ROOT
        / "src-tauri"
        / "target"
        / "aarch64-unknown-linux-gnu"
        / "release"
        / "ticketchan-kylin"
    )
    if not bin_path.is_file():
        raise RuntimeError(f"未找到交叉编译产物: {bin_path}")

    pdfium_so = ensure_pdfium_arm64()
    font_path = ensure_cjk_font()

    print("\n▶ 校验二进制 ABI 与银河麒麟 V10 SP1 (glibc <= 2.31) 兼容性...")
    run([sys.executable, str(ROOT / "scripts" / "verify-elf-kylin.py"), "--arch", "aarch64", str(bin_path)])
    run([sys.executable, str(ROOT / "scripts" / "verify-elf-kylin.py"), "--arch", "aarch64", str(pdfium_so)])

    package_tarball(bin_path, pdfium_so, font_path)


if __name__ == "__main__":
    main()
