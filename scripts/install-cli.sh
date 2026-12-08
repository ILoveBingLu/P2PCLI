#!/usr/bin/env bash
# 一键安装独立纯命令行版 p2pcli（macOS / Linux）：不需先装桌面 GUI。
# 用法示例：
#   curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash -s -- --canary --install-skill

set -euo pipefail

REPO="${P2PCLI_REPO:-ILoveBingLu/P2PCLI}"
CHANNEL="stable"
VERSION=""
INSTALL_DIR="${P2PCLI_INSTALL_DIR:-$HOME/.local/bin}"
MIRROR=""
BASE_URL=""
INSTALL_SKILL=0
VERIFY=1

usage() {
  cat <<'EOF'
安装纯命令行版 p2pcli (macOS / Linux)

用法:
  install-cli.sh [选项]

选项:
  --canary           安装最新 Canary 通道版本
  --version <ver>    安装指定版本号（例如 0.1.38 或 0.1.38-canary.1.ilovebinglu）
  --dir <path>       安装目录（默认：~/.local/bin）
  --mirror <prefix>  GitHub 下载前缀镜像（如 https://ghfast.top/）
  --base-url <url>   直接指定包含发布文件与 SHA256SUMS 的目录 URL
  --install-skill    安装后自动运行 `p2pcli skill install` 写入本机 AI 技能说明
  --no-verify        跳过 SHA256SUMS 校验（不推荐）
  -h, --help         显示帮助
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --canary)
      CHANNEL="canary"
      shift
      ;;
    --version)
      VERSION="${2:-}"
      [ -n "$VERSION" ] || { echo "缺少 --version 参数值" >&2; exit 1; }
      shift 2
      ;;
    --dir)
      INSTALL_DIR="${2:-}"
      [ -n "$INSTALL_DIR" ] || { echo "缺少 --dir 参数值" >&2; exit 1; }
      shift 2
      ;;
    --mirror)
      MIRROR="${2:-}"
      shift 2
      ;;
    --base-url)
      BASE_URL="${2:-}"
      [ -n "$BASE_URL" ] || { echo "缺少 --base-url 参数值" >&2; exit 1; }
      shift 2
      ;;
    --install-skill)
      INSTALL_SKILL=1
      shift
      ;;
    --no-verify)
      VERIFY=0
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "未知参数：$1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

prefix_url() {
  local raw="$1"
  if [ -n "$MIRROR" ]; then
    local trimmed_mirror="${MIRROR%/}"
    echo "${trimmed_mirror}/${raw}"
  else
    echo "${raw}"
  fi
}

fetch_to() {
  local url="$1"
  local dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dest" "$url"
  else
    echo "错误：需要 curl 或 wget 才能下载安装包" >&2
    exit 1
  fi
}

fetch_text() {
  local url="$1"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO- "$url"
  else
    echo "错误：需要 curl 或 wget" >&2
    exit 1
  fi
}

parse_json_version() {
  sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1
}

sha256_of() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$file" | awk '{print $NF}'
  else
    echo "错误：找不到 sha256sum / shasum / openssl，无法校验证书哈希" >&2
    exit 1
  fi
}

OS="$(uname -s)"
ARCH="$(uname -m)"
TARGET=""
LEGACY_MAC_ARCH=""

case "${OS}:${ARCH}" in
  Darwin:arm64|Darwin:aarch64)
    TARGET="aarch64-apple-darwin"
    LEGACY_MAC_ARCH="aarch64"
    ;;
  Darwin:x86_64)
    TARGET="x86_64-apple-darwin"
    LEGACY_MAC_ARCH="x64"
    ;;
  Linux:x86_64|Linux:amd64)
    TARGET="x86_64-unknown-linux-gnu"
    ;;
  Linux:aarch64|Linux:arm64)
    TARGET="aarch64-unknown-linux-gnu"
    ;;
  *)
    echo "暂不支持的系统架构：${OS}/${ARCH}" >&2
    exit 1
    ;;
esac

if [ -n "$VERSION" ]; then
  VERSION="${VERSION#v}"
  VERSION="${VERSION#canary-v}"
  if [[ "$VERSION" == *"-canary."* ]]; then
    CHANNEL="canary"
  fi
fi

if [ -z "$BASE_URL" ]; then
  if [ -z "$VERSION" ]; then
    if [ "$CHANNEL" = "canary" ]; then
      manifest_url="$(prefix_url "https://github.com/${REPO}/releases/download/canary/latest.json")"
    else
      manifest_url="$(prefix_url "https://github.com/${REPO}/releases/latest/download/latest.json")"
    fi
    VERSION="$(fetch_text "$manifest_url" | parse_json_version)"
    [ -n "$VERSION" ] || { echo "无法从 ${manifest_url} 解析版本号" >&2; exit 1; }
  fi
  if [[ "$VERSION" == *"-canary."* ]] || [ "$CHANNEL" = "canary" ]; then
    TAG="canary-v${VERSION}"
    FILE_PREFIX="P2PCLI-Canary"
  else
    TAG="v${VERSION}"
    FILE_PREFIX="P2PCLI"
  fi
  BASE_URL="$(prefix_url "https://github.com/${REPO}/releases/download/${TAG}")"
else
  BASE_URL="${BASE_URL%/}"
  if [ -z "$VERSION" ]; then
    VERSION="$(fetch_text "${BASE_URL}/latest.json" | parse_json_version)"
    [ -n "$VERSION" ] || { echo "无法从 ${BASE_URL}/latest.json 解析版本号" >&2; exit 1; }
  fi
  if [[ "$VERSION" == *"-canary."* ]] || [ "$CHANNEL" = "canary" ]; then
    FILE_PREFIX="P2PCLI-Canary"
  else
    FILE_PREFIX="P2PCLI"
  fi
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

VERIFY_EXPECTED() {
  local filename="$1"
  local filepath="$2"
  local sums_file="${TMP_DIR}/SHA256SUMS"
  [ "$VERIFY" -eq 1 ] || return 0
  if [ ! -f "$sums_file" ]; then
    if ! fetch_to "${BASE_URL}/SHA256SUMS" "$sums_file" 2>/dev/null; then
      echo "错误：未找到 SHA256SUMS 校验文件（如确认跳过可加 --no-verify）" >&2
      exit 1
    fi
  fi
  local expected
  expected="$(awk -v name="$filename" '$2 == name { print $1; exit }' "$sums_file")"
  if [ -z "$expected" ]; then
    echo "错误：SHA256SUMS 中没有 ${filename} 的哈希记录" >&2
    exit 1
  fi
  local actual
  actual="$(sha256_of "$filepath")"
  if [ "$actual" != "$expected" ]; then
    echo "错误：${filename} SHA-256 校验失败（期望 ${expected}，实际 ${actual}）" >&2
    exit 1
  fi
}

CLI_ARCHIVE="p2pcli-cli_${VERSION}_${TARGET}.tar.gz"
ARCHIVE_PATH="${TMP_DIR}/${CLI_ARCHIVE}"
EXTRACT_DIR="${TMP_DIR}/extract"
mkdir -p "$EXTRACT_DIR"

echo "正在下载 P2PCLI CLI (${VERSION} / ${TARGET})..."
if fetch_to "${BASE_URL}/${CLI_ARCHIVE}" "$ARCHIVE_PATH" 2>/dev/null; then
  VERIFY_EXPECTED "$CLI_ARCHIVE" "$ARCHIVE_PATH"
  tar -xzf "$ARCHIVE_PATH" -C "$EXTRACT_DIR"
  BIN_SRC="${EXTRACT_DIR}/p2pcli"
elif [ -n "$LEGACY_MAC_ARCH" ]; then
  LEGACY_ARCHIVE="${FILE_PREFIX}_${VERSION}_${LEGACY_MAC_ARCH}.app.tar.gz"
  ARCHIVE_PATH="${TMP_DIR}/${LEGACY_ARCHIVE}"
  echo "当前版本未单独提供 ${CLI_ARCHIVE}，尝试从 ${LEGACY_ARCHIVE} 提取 p2pcli..."
  fetch_to "${BASE_URL}/${LEGACY_ARCHIVE}" "$ARCHIVE_PATH"
  VERIFY_EXPECTED "$LEGACY_ARCHIVE" "$ARCHIVE_PATH"
  tar -xzf "$ARCHIVE_PATH" -C "$EXTRACT_DIR"
  BIN_SRC="$(find "$EXTRACT_DIR" -path '*/Contents/MacOS/p2pcli' -type f | head -n 1 || true)"
  [ -n "$BIN_SRC" ] || { echo "未能从 ${LEGACY_ARCHIVE} 里找到 Contents/MacOS/p2pcli" >&2; exit 1; }
else
  echo "下载 ${BASE_URL}/${CLI_ARCHIVE} 失败；较早版本尚未单独打包 Linux 独立 CLI，请升级版本或加 --canary" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"
DEST_BIN="${INSTALL_DIR}/p2pcli"
TMP_BIN="${INSTALL_DIR}/.p2pcli.tmp.$$"
cp "$BIN_SRC" "$TMP_BIN"
chmod 755 "$TMP_BIN"
mv -f "$TMP_BIN" "$DEST_BIN"

echo "已安装：${DEST_BIN}"
"$DEST_BIN" --version || true

if [ "$INSTALL_SKILL" -eq 1 ]; then
  echo "正在为本机命令行 AI 安装 p2pcli 技能说明..."
  "$DEST_BIN" skill install || true
fi

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo ""
    echo "提示：${INSTALL_DIR} 暂未在当前 PATH 中，可添加到 shell 配置："
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
