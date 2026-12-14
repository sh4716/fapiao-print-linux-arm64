#!/usr/bin/env bash
# ==============================================================================
# Debian 10 Buster (glibc 2.28 + GCC 8.3 GLIBCXX_3.4.25) 容器内离线构建脚本
# 由 GitHub Actions (.github/workflows/build-kylin-arm64.yml) 在 ARM64 / x86_64
# 两个原生 Runner 的 debian:10 容器内调用，也可直接在本地 Docker 中运行。
# ==============================================================================
set -euo pipefail

BUILD_MODE="${BUILD_MODE:-all}"
TARGET_ARCH_LABEL="${TARGET_ARCH_LABEL:-$(uname -m | sed 's/aarch64/arm64/; s/x86_64/x64/')}"
HOST_UID="${HOST_UID:-}"
HOST_GID="${HOST_GID:-}"

cleanup_perms() {
  if [ -n "$HOST_UID" ] && [ -n "$HOST_GID" ]; then
    chown -R "${HOST_UID}:${HOST_GID}" /work/dist /work/src-tauri/target /work/.kylin-build-cache /cargo/registry /cargo/git 2>/dev/null || true
  fi
}
trap cleanup_perms EXIT

echo "=== 1. 配置 Debian 10 (Buster) Archive 软件源并安装编译工具链 ==="
cat > /etc/apt/sources.list << 'APT_EOF'
deb http://archive.debian.org/debian buster main
deb http://archive.debian.org/debian-security buster/updates main
APT_EOF
echo 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99no-check-valid-until

export DEBIAN_FRONTEND=noninteractive
for attempt in 1 2 3; do
  if apt-get update && apt-get install -y --no-install-recommends --fix-missing \
    ca-certificates curl git build-essential pkg-config \
    cmake clang-13 libclang-13-dev \
    python3 tar gzip fonts-wqy-microhei; then
    break
  fi
  echo "⚠ apt-get 第 ${attempt} 次尝试失败，5 秒后重试..."
  if [ "$attempt" -eq 3 ]; then
    exit 1
  fi
  sleep 5
done

echo "=== 工具链基线验证 ==="
ldd --version | sed -n '1p'
g++ --version | sed -n '1p'
cmake --version | sed -n '1p'

echo "=== 2. 安装 Rust stable 工具链 ==="
export CARGO_HOME=/cargo
export RUSTUP_HOME=/tmp/rustup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable --no-modify-path
export PATH="/cargo/bin:$PATH"
rustc --version
cargo --version

cd /work
export ARCH_LABEL="$TARGET_ARCH_LABEL"
export MAX_GLIBC=2.28
export MAX_GLIBCXX=3.4.25
export OCR_FROM_SOURCE=1

if [ "$(uname -m)" = "aarch64" ]; then
  export CXXFLAGS="-flax-vector-conversions"
fi

# 显式定位 libclang-13（供 ocr-rs/bindgen 0.69.5 使用，不链接进最终产物）
LIBCLANG_SO="$(find /usr/lib -name 'libclang*.so*' 2>/dev/null | grep -E 'llvm-13|clang-13|libclang-13' | sed -n '1p' || find /usr/lib -name 'libclang*.so*' 2>/dev/null | sed -n '1p' || true)"
if [ -n "$LIBCLANG_SO" ]; then
  export LIBCLANG_PATH="$(dirname "$LIBCLANG_SO")"
  echo "LIBCLANG_PATH=$LIBCLANG_PATH ($LIBCLANG_SO)"
fi

if [ "$BUILD_MODE" != "ocr" ]; then
  echo "=== 3. 构建并校验轻量版 (${TARGET_ARCH_LABEL}) ==="
  bash scripts/build-kylin-linux.sh light
fi

if [ "$BUILD_MODE" != "light" ]; then
  echo "=== 4. 构建并校验 OCR 完整版 (${TARGET_ARCH_LABEL}) ==="
  bash scripts/build-kylin-linux.sh ocr
fi

echo "=== 5. 在纯净 Debian 10 容器内执行 --self-check 冒烟测试 ==="
mkdir -p /tmp/linux-smoke
for pkg in /work/dist/*_linux_${TARGET_ARCH_LABEL}*_offline.tar.gz; do
  echo "--- 测试离线包: $pkg ---"
  rm -rf /tmp/linux-smoke/*
  tar -xzf "$pkg" -C /tmp/linux-smoke
  APP_DIR="$(find /tmp/linux-smoke -maxdepth 1 -mindepth 1 -type d | sed -n '1p')"
  "$APP_DIR/启动发票酱.sh" --self-check
done

echo "=== 构建与校验全部完成 (${TARGET_ARCH_LABEL}) ==="
