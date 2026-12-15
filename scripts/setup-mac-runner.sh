#!/usr/bin/env bash
# 在 macOS Apple Silicon（macmini1 / macmini2）一键安装并启动 P2PCLI Canary 专用 GitHub Actions Self-Hosted Runner。
# 用法：
#   ./scripts/setup-mac-runner.sh <macmini1|macmini2> <GITHUB_REGISTRATION_TOKEN>
# 获取一次性注册 Token（需仓库管理员 ILoveBingLu）：
#   https://github.com/ILoveBingLu/P2PCLI/settings/actions/runners/new
# 安全说明：
#   本 Runner 仅用于 canary-release.yml 中受信任维护者触发的 workflow_dispatch，不会响应外部 PR。
set -euo pipefail

NODE_LABEL="${1:-}"
REG_TOKEN="${2:-}"
REPO_URL="https://github.com/ILoveBingLu/P2PCLI"
RUNNER_DIR="$HOME/actions-runner-p2pcli"

if [ -z "$NODE_LABEL" ] || [ -z "$REG_TOKEN" ]; then
  echo "用法: $0 <macmini1|macmini2> <GITHUB_REGISTRATION_TOKEN>" >&2
  exit 1
fi

if [ "$NODE_LABEL" != "macmini1" ] && [ "$NODE_LABEL" != "macmini2" ]; then
  echo "节点标签仅支持 macmini1 或 macmini2，收到: $NODE_LABEL" >&2
  exit 1
fi

if [ "$(uname -s)" != "Darwin" ] || [ "$(uname -m)" != "arm64" ]; then
  echo "此脚本仅适用于 Apple Silicon macOS (arm64)" >&2
  exit 1
fi

mkdir -p "$RUNNER_DIR"
cd "$RUNNER_DIR"

if [ ! -x "./config.sh" ]; then
  echo "正在获取最新官方 actions/runner macOS ARM64 版本..."
  LATEST_TAG="$(curl -fsSL https://api.github.com/repos/actions/runner/releases/latest | node -e 'const d=JSON.parse(require("fs").readFileSync(0,"utf8")); process.stdout.write(d.tag_name);')"
  VER="${LATEST_TAG#v}"
  TARBALL="actions-runner-osx-arm64-${VER}.tar.gz"
  URL="https://github.com/actions/runner/releases/download/${LATEST_TAG}/${TARBALL}"
  echo "下载 ${URL}..."
  curl -fL "$URL" -o "$TARBALL"
  tar xzf "$TARBALL"
  rm -f "$TARBALL"
fi

# 确保自托管 Runner 进程能找到 Cargo / Rustup / Homebrew / Node / pnpm
RUNNER_PATH="$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
printf '%s\n' "$RUNNER_PATH" > "$RUNNER_DIR/.path"
cat > "$RUNNER_DIR/.env" <<'ENVEOF'
RUSTFLAGS=-C debuginfo=0
CARGO_INCREMENTAL=0
COREPACK_ENABLE_AUTO_PIN=0
ENVEOF

# 若之前装过服务先平滑卸载再重注册
if [ -x "./svc.sh" ]; then
  ./svc.sh stop >/dev/null 2>&1 || true
  ./svc.sh uninstall >/dev/null 2>&1 || true
fi

./config.sh \
  --url "$REPO_URL" \
  --token "$REG_TOKEN" \
  --name "p2pcli-${NODE_LABEL}" \
  --labels "p2pcli-mac,${NODE_LABEL}" \
  --work "_work" \
  --unattended \
  --replace

./svc.sh install
./svc.sh start
./svc.sh status
echo "完成：${NODE_LABEL} 自托管 Runner 已注册并常驻运行（目录：${RUNNER_DIR}）。"
echo "后续发版直接运行：pnpm canary:dispatch --matrix fleet（会自动在 macmini1 / macmini2 中选空闲更轻的一台，均重时回落 GitHub 云端）。"
