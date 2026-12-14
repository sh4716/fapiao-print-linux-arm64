#!/usr/bin/env bash
# ==============================================================================
# 发票酱 — 银河麒麟 V10 SP1 (飞腾 D3000 aarch64) 离线包一键构建脚本
#
# 适用环境：
#   1. GitHub Actions ubuntu-24.04-arm + container: ubuntu:20.04（推荐，与麒麟 V10 SP1 同 glibc 2.31 基线）
#   2. Docker ubuntu:20.04 (linux/arm64) 容器
#   3. 直接在飞腾 D3000 银河麒麟 V10 SP1 实机上运行（需有编译工具链）
#
# 用法：
#   bash scripts/build-kylin-linux.sh [light|ocr|all]
#
# 环境变量（可选）：
#   ARCH_LABEL=arm64              # 产物架构标识（默认根据 uname -m 自动识别）
#   PDFIUM_LIB=/path/libpdfium.so # 已有本地 libpdfium.so 时跳过下载（纯离线编译用）
#   CJK_FONT=/path/font.ttf       # 已有本地中文字体时打包进离线包 fonts/
#   OCR_FROM_SOURCE=1             # 强制从源码编译 MNN（确保 GLIBCXX <= 3.4.28 与 glibc <= 2.31）
# ==============================================================================
set -euo pipefail

MODE="${1:-all}"
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(node -p "require('$ROOT_DIR/package.json').version" 2>/dev/null || python3 -c "import json; print(json.load(open('$ROOT_DIR/package.json'))['version'])")"
UNAME_M="$(uname -m)"

case "$UNAME_M" in
  aarch64|arm64)
    ARCH_LABEL="${ARCH_LABEL:-arm64}"
    ELF_ARCH="aarch64"
    PDFIUM_ARCH="linux-arm64"
    ;;
  x86_64|amd64)
    ARCH_LABEL="${ARCH_LABEL:-x64}"
    ELF_ARCH="x86_64"
    PDFIUM_ARCH="linux-x64"
    ;;
  loongarch64)
    ARCH_LABEL="${ARCH_LABEL:-loong64}"
    ELF_ARCH="loongarch64"
    PDFIUM_ARCH=""
    ;;
  *)
    ARCH_LABEL="${ARCH_LABEL:-$UNAME_M}"
    ELF_ARCH="$UNAME_M"
    PDFIUM_ARCH=""
    ;;
esac

DIST_DIR="$ROOT_DIR/dist"
CACHE_DIR="$ROOT_DIR/.kylin-build-cache"
mkdir -p "$DIST_DIR" "$CACHE_DIR"

echo "============================================================"
echo "  发票酱 v${VERSION} — 国产化离线构建 (${ELF_ARCH} / mode=${MODE})"
echo "============================================================"

# 1. 准备 libpdfium.so
PDFIUM_SO="${PDFIUM_LIB:-$CACHE_DIR/libpdfium-${ARCH_LABEL}.so}"
if [ ! -f "$PDFIUM_SO" ]; then
  if [ -z "$PDFIUM_ARCH" ]; then
    echo "❌ 当前架构 (${ELF_ARCH}) 无官方 pdfium 预编译包，请通过 PDFIUM_LIB=/path/to/libpdfium.so 指定"
    exit 1
  fi
  echo "▶ 获取离线组件 libpdfium.so (${PDFIUM_ARCH})..."
  TGZ="$CACHE_DIR/pdfium-${PDFIUM_ARCH}.tgz"
  PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7834/pdfium-${PDFIUM_ARCH}.tgz"
  curl -fL --retry 3 -o "$TGZ" "$PDFIUM_URL" || \
    curl -fL --retry 3 -o "$TGZ" "https://gh-proxy.com/${PDFIUM_URL}"
  TMP_PDF="$CACHE_DIR/pdfium_extract"
  rm -rf "$TMP_PDF" && mkdir -p "$TMP_PDF"
  tar -xzf "$TGZ" -C "$TMP_PDF"
  FOUND_SO="$(find "$TMP_PDF" -name 'libpdfium.so' | head -n 1)"
  if [ -z "$FOUND_SO" ]; then
    echo "❌ 未能在压缩包中找到 libpdfium.so"
    exit 1
  fi
  cp "$FOUND_SO" "$PDFIUM_SO"
  rm -rf "$TMP_PDF"
fi
echo "✓ libpdfium.so: $PDFIUM_SO ($(du -h "$PDFIUM_SO" | cut -f1))"
python3 "$ROOT_DIR/scripts/verify-elf-kylin.py" --arch "$ELF_ARCH" "$PDFIUM_SO"

# 2. 准备离线中文字体（优先使用环境变量或系统已安装的开源紧凑中文字体）
FONT_FILE="${CJK_FONT:-}"
if [ -z "$FONT_FILE" ] || [ ! -f "$FONT_FILE" ]; then
  for cand in \
    /usr/share/fonts/truetype/wqy/wqy-microhei.ttc \
    /usr/share/fonts/truetype/wqy/wqy-zenhei.ttc \
    /usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf \
    /usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc; do
    if [ -f "$cand" ]; then
      FONT_FILE="$cand"
      break
    fi
  done
fi
if [ -n "$FONT_FILE" ] && [ -f "$FONT_FILE" ]; then
  echo "✓ 内置离线中文字体: $FONT_FILE ($(du -h "$FONT_FILE" | cut -f1))"
else
  echo "⚠ 未找到内置中文字体，离线包将自动回退调用银河麒麟系统字体"
fi

# 3. 打包离线目录的通用函数
package_offline() {
  local VARIANT="$1"   # light | ocr
  local BIN_PATH="$2"
  local PKG_NAME
  if [ "$VARIANT" = "ocr" ]; then
    PKG_NAME="TicketChan_${VERSION}_kylin_${ARCH_LABEL}_ocr_offline"
  else
    PKG_NAME="TicketChan_${VERSION}_kylin_${ARCH_LABEL}_offline"
  fi
  local STAGE="$DIST_DIR/$PKG_NAME"
  rm -rf "$STAGE"
  mkdir -p "$STAGE/tools" "$STAGE/fonts"

  cp "$BIN_PATH" "$STAGE/ticketchan-kylin"
  chmod +x "$STAGE/ticketchan-kylin"
  cp "$PDFIUM_SO" "$STAGE/tools/libpdfium.so"
  cp "$ROOT_DIR/src-tauri/icons/128x128.png" "$STAGE/icon.png"

  if [ -n "$FONT_FILE" ] && [ -f "$FONT_FILE" ]; then
    local FEXT="${FONT_FILE##*.}"
    cp "$FONT_FILE" "$STAGE/fonts/cjk.${FEXT}"
  fi

  if [ "$VARIANT" = "ocr" ]; then
    mkdir -p "$STAGE/models"
    cp "$ROOT_DIR/src-tauri/models/PP-OCRv6_small_det.mnn" "$STAGE/models/"
    cp "$ROOT_DIR/src-tauri/models/PP-OCRv6_small_rec.mnn" "$STAGE/models/"
    cp "$ROOT_DIR/src-tauri/models/ppocr_keys_v6_small.txt" "$STAGE/models/"
  fi

  # 一键启动脚本
  cat > "$STAGE/启动发票酱.sh" << 'EOF'
#!/usr/bin/env bash
DIR="$(cd "$(dirname "$0")" && pwd)"
export LD_LIBRARY_PATH="$DIR/tools:$DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$DIR/ticketchan-kylin" "$@"
EOF
  chmod +x "$STAGE/启动发票酱.sh"

  # 一键环境自检脚本
  cat > "$STAGE/环境自检.sh" << 'EOF'
#!/usr/bin/env bash
DIR="$(cd "$(dirname "$0")" && pwd)"
export LD_LIBRARY_PATH="$DIR/tools:$DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
"$DIR/ticketchan-kylin" --self-check
echo ""
read -rp "按回车键退出..." _ 2>/dev/null || true
EOF
  chmod +x "$STAGE/环境自检.sh"

  # 免 root 桌面快捷方式安装脚本
  cat > "$STAGE/安装桌面快捷方式.sh" << 'EOF'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
DESKTOP_CONTENT="[Desktop Entry]
Version=1.0
Type=Application
Name=发票酱
Name[zh_CN]=发票酱
Comment=电子发票批量排版与离线打印工具（国产化离线版）
Exec=\"${DIR}/启动发票酱.sh\"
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
    # 银河麒麟/UKUI 信任桌面快捷方式（若命令存在）
    gio set "$DESK_FILE" metadata::trusted true 2>/dev/null || true
    echo "✓ 已创建桌面快捷方式: $DESK_FILE"
  fi
done
echo "完成！现在可以直接双击桌面「发票酱」图标运行。"
EOF
  chmod +x "$STAGE/安装桌面快捷方式.sh"

  # 离线中文使用说明
  cat > "$STAGE/使用说明-银河麒麟.txt" << EOF
发票酱 v${VERSION} — 银河麒麟 V10 SP1 (飞腾 ARM64) 纯离线版
============================================================

一、特点
- 零系统依赖安装：不依赖 libwebkit2gtk-4.1、不依赖 apt 联网安装，内网解压即用。
- 完整内置组件：已内置 PDFium 渲染库 (tools/libpdfium.so) 与中文字体，支持 PDF/OFD/XML/图片排版、矢量直通、老打印机兼容栅格化、系统 CUPS 静默打印。
$(if [ "$VARIANT" = "ocr" ]; then echo "- 内置离线 OCR：已包含 PP-OCRv6 离线模型 (models/)，支持扫描件和拍照发票离线识别。"; else echo "- 轻量版说明：电子发票 PDF/OFD/XML 无需 OCR 即可毫秒级直提金额与销方信息；若需识别图片/扫描件，请使用 OCR 离线版。"; fi)

二、使用方法（免管理员权限）
1. 将本压缩包完整解压到任意目录（例如 ~/发票酱），请勿仅单独复制主程序文件。
2. 首次使用建议先运行「安装桌面快捷方式.sh」，随后双击桌面「发票酱」图标即可启动；
   或直接终端执行：./启动发票酱.sh
3. 启动后会自动调用系统自带浏览器（奇安信 / 360 / Chromium）以独立应用窗口打开；关闭窗口后后台程序自动退出。

三、内网高级用法
- 环境自检（检查 PDFium / 字体 / 打印机 / OCR）：
    ./启动发票酱.sh --self-check
- 作为局域网共享打印服务运行（常驻不自动弹窗）：
    ./启动发票酱.sh --bind 0.0.0.0 --port 18080 --no-browser
- 指定特定浏览器启动：
    TICKETCHAN_BROWSER=/usr/bin/qaxbrowser-safe ./启动发票酱.sh

四、常见问题
1. 找不到打印机：请先在银河麒麟「设置 → 打印机」中正常添加打印机并测试页通过（系统基于 CUPS）。
2. 老式/国产打印机出现丢字或红章缺失：请在左侧「打印 → 老打印机兼容」开启开关后重试。
3. 导出/重命名提示路径问题：建议通过点击界面「➕ 添加」选择磁盘文件（系统原生对话框返回真实路径，支持批量重命名与列表记忆）。
EOF

  # 打包 tar.gz（保持可执行权限与目录结构）
  local TARBALL="$DIST_DIR/${PKG_NAME}.tar.gz"
  rm -f "$TARBALL"
  tar -czf "$TARBALL" -C "$DIST_DIR" "$PKG_NAME"
  rm -rf "$STAGE"
  echo "✅ 生成离线包: $TARBALL ($(du -h "$TARBALL" | cut -f1))"
}

# 4. 编译轻量版
if [ "$MODE" = "light" ] || [ "$MODE" = "all" ]; then
  echo ""
  echo "▶ [轻量版] 编译 ticketchan-kylin (standalone, 无 GTK/WebKit/OpenSSL)..."
  cargo build --manifest-path "$ROOT_DIR/src-tauri/Cargo.toml" \
    --release --no-default-features --features standalone --bin ticketchan-kylin
  BIN_LIGHT="$ROOT_DIR/src-tauri/target/release/ticketchan-kylin"
  python3 "$ROOT_DIR/scripts/verify-elf-kylin.py" --arch "$ELF_ARCH" "$BIN_LIGHT"
  package_offline "light" "$BIN_LIGHT"
fi

# 5. 编译 OCR 版
if [ "$MODE" = "ocr" ] || [ "$MODE" = "all" ]; then
  echo ""
  echo "▶ [OCR版] 编译 ticketchan-kylin (standalone + PP-OCRv6)..."
  OCR_FEATURES="standalone,ocr"
  if [ "${OCR_FROM_SOURCE:-1}" = "1" ]; then
    OCR_FEATURES="standalone,ocr-static"
    MNN_SRC="${MNN_SOURCE_DIR:-$CACHE_DIR/MNN-3.4.1}"
    MNN_BUILD="$CACHE_DIR/MNN-3.4.1-build-${ARCH_LABEL}"
    if [ ! -f "$MNN_SRC/CMakeLists.txt" ]; then
      echo "  ▶ 获取 MNN 3.4.1 源码到缓存目录..."
      rm -rf "$MNN_SRC"
      git clone --depth=1 --branch=3.4.1 https://github.com/alibaba/MNN.git "$MNN_SRC" || \
        git clone --depth=1 --branch=3.4.1 https://gh-proxy.com/https://github.com/alibaba/MNN.git "$MNN_SRC"
    fi
    if [ ! -f "$MNN_BUILD/libMNN.a" ]; then
      echo "  ▶ 本地源码编译通用 ARMv8/NEON 静态库 libMNN.a（禁用 ARM82/i8mm/SME2，兼容 GCC 9 与全系飞腾/鲲鹏 CPU）..."
      rm -rf "$MNN_BUILD"
      cmake -S "$MNN_SRC" -B "$MNN_BUILD" \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DMNN_BUILD_SHARED_LIBS=OFF \
        -DMNN_SEP_BUILD=OFF \
        -DMNN_BUILD_TOOLS=OFF \
        -DMNN_BUILD_DEMO=OFF \
        -DMNN_BUILD_TEST=OFF \
        -DMNN_BUILD_BENCHMARK=OFF \
        -DMNN_BUILD_QUANTOOLS=OFF \
        -DMNN_BUILD_CONVERTER=OFF \
        -DMNN_ARM82=OFF \
        -DMNN_SME2=OFF \
        -DMNN_KLEIDIAI=OFF \
        -DMNN_SUPPORT_BF16=OFF \
        -DMNN_LOW_MEMORY=OFF
      cmake --build "$MNN_BUILD" --target MNN -j"$(nproc)"
    else
      echo "  ✓ 复用缓存的 libMNN.a: $MNN_BUILD/libMNN.a"
    fi
    export MNN_LIB_DIR="$MNN_BUILD"
    export MNN_INCLUDE_DIR="$MNN_SRC/include"
  fi
  cargo build --manifest-path "$ROOT_DIR/src-tauri/Cargo.toml" \
    --release --no-default-features --features "$OCR_FEATURES" --bin ticketchan-kylin
  BIN_OCR="$ROOT_DIR/src-tauri/target/release/ticketchan-kylin"
  python3 "$ROOT_DIR/scripts/verify-elf-kylin.py" --arch "$ELF_ARCH" "$BIN_OCR"
  package_offline "ocr" "$BIN_OCR"
fi

echo ""
echo "=== 最终国产化离线产物 ==="
ls -lh "$DIST_DIR"/*.tar.gz
