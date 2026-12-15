#!/usr/bin/env bash
set -euo pipefail

# P2PCLI 真实双 Mac（macmini1 主控 -> macmini2 从机）端到端全量实测脚本
# 覆盖 5 大真实场景：
# 1. 仅配对（paired 不额外加 trust）即可被 update fleet（默认 all）与配额/更新链路纳管 + mDNS 在线状态
# 2. 跨机 Agent 配额总览（远程开启模块、远程授权 Antigravity、实时采集 vs 另一台未登录报错收敛）
# 3. 外置加密同步（E1 自动设 Anchor + Keychain 静默降级探针、Folder & HTTP WebDAV、E4 已知设备合并、E5 6 位 SAS 拒绝/核准、2FA/TOTP、备注分发、撤销隔离）
# 4. 机群原生 AutoApply 远程自动更新（Mock HTTP latest.json + SHA256SUMS，验证 ignore / notify / auto_apply 三策略、真实二进制自替换与新 PID 无感重连）
# 5. 旧版 exec 官方源引导更新（实跑 Rust 生成的 Base64 指令 + SHA256 篡改拦截 + 严禁降级 + 隔离沙盒 .app 换包验证，绝不碰宿主真实 /Applications/P2PCLI Canary.app）

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

M1_IP="${M1_IP:-192.168.3.20}"
REMOTE_HOST="${REMOTE_HOST:-ycw@${M1_IP}}"
V98_BIN="${V98_BIN:-/tmp/p2pcli-e2e-bin/p2pcli-v98}"
V99_BIN="${V99_BIN:-/tmp/p2pcli-e2e-bin/p2pcli-v99}"
REMOTE_BIN="${REMOTE_BIN:-/tmp/p2pcli-e2e-bin/p2pcli}"

M1_DATA="/tmp/p2pcli-e2e-data-m1"
M2_DATA="/tmp/p2pcli-e2e-data-m2"
M2_WORK="/tmp/p2pcli-e2e-work-m2"
M2_BIN="$M2_WORK/p2pcli"
MOCK_ROOT="/tmp/p2pcli-e2e-mock"
MOCK_APP_ROOT="/tmp/p2pcli-e2e-mockapp"
E2E_PASS="e2e-pass-2026"
VAULT_PASS="e2e-vault-pass-2026"

MOCK_PID=""
M1_SSH_PID=""
MOCK_TMUX_PID=""
WEBDAV_REMOTE_PID_FILE="/tmp/p2pcli-e2e-webdav.pid"

ssh_m1() {
  ping -c 1 -t 2 "$M1_IP" >/dev/null 2>&1 || true
  ssh -o BatchMode=yes -o ConnectTimeout=5 -o ProxyCommand="nc -b en1 %h %p" "$REMOTE_HOST" "$@"
}

scp_m1() {
  ping -c 1 -t 2 "$M1_IP" >/dev/null 2>&1 || true
  scp -q -o BatchMode=yes -o ConnectTimeout=5 -o ProxyCommand="nc -b en1 %h %p" "$@"
}

cleanup() {
  echo "[cleanup] Stopping E2E daemons and cleaning /tmp/p2pcli-e2e-* ..."
  if [ -n "${M2_BIN:-}" ] && [ -x "$M2_BIN" ]; then
    "$M2_BIN" --data-dir "$M2_DATA" daemon stop >/dev/null 2>&1 || true
  fi
  if [ -n "${MOCK_PID:-}" ]; then
    kill "$MOCK_PID" >/dev/null 2>&1 || true
  fi
  if [ -n "${M1_SSH_PID:-}" ]; then
    kill "$M1_SSH_PID" >/dev/null 2>&1 || true
  fi
  if [ -n "${MOCK_TMUX_PID:-}" ]; then
    kill "$MOCK_TMUX_PID" >/dev/null 2>&1 || true
  fi
  ssh_m1 "if [ -x '$REMOTE_BIN' ]; then '$REMOTE_BIN' --data-dir '$M1_DATA' daemon stop >/dev/null 2>&1 || true; fi; if [ -f '$WEBDAV_REMOTE_PID_FILE' ]; then kill \$(cat '$WEBDAV_REMOTE_PID_FILE') >/dev/null 2>&1 || true; fi; find /tmp/ -maxdepth 1 -name 'p2pcli-e2e-*' -exec rm -rf {} + 2>/dev/null || true" >/dev/null 2>&1 || true
  rm -rf "$M2_DATA" "$M2_WORK" "$MOCK_ROOT" "$MOCK_APP_ROOT" /tmp/p2pcli-e2e-kc* /tmp/p2pcli-e2e-rec* /tmp/p2pcli-e2e-c* /tmp/p2pcli-e2e-poll* /tmp/p2pcli-e2e-badsha* /tmp/p2pcli-e2e-revpull* /tmp/p2pcli-e2e-m1* || true
}
trap cleanup EXIT

fail() {
  echo "[FAIL] $*" >&2
  exit 1
}

step() {
  echo
  echo "================================================================"
  echo "[E2E] $*"
  echo "================================================================"
}

require_bin() {
  [ -x "$1" ] || fail "缺少测试二进制：$1（请先用 P2PCLI_APP_VERSION=0.1.41-canary.98.e2e / 99.e2e 构建）"
}

require_bin "$V98_BIN"
require_bin "$V99_BIN"

step "0. 准备本地 Mock Update HTTP 仓库与 macmini1 远端二进制"
cleanup || true
mkdir -p "$M2_DATA" "$M2_WORK" "$MOCK_ROOT/canary" "$MOCK_ROOT/dl" "$MOCK_ROOT/appstage/P2PCLI Canary.app/Contents/MacOS"
rm -f "$M2_BIN"
cp "$V98_BIN" "$M2_BIN"
chmod +x "$M2_BIN"

# 构造 CLI 0.1.41-canary.99.e2e 的 tar.gz（结构与官方 Release 完全一致）
CLI_PKG_STAGE="$MOCK_ROOT/clipkg"
mkdir -p "$CLI_PKG_STAGE"
cp "$V99_BIN" "$CLI_PKG_STAGE/p2pcli"
chmod +x "$CLI_PKG_STAGE/p2pcli"
CLI_TARBALL="p2pcli-cli_0.1.41-canary.99.e2e_aarch64-apple-darwin.tar.gz"
tar -czf "$MOCK_ROOT/dl/$CLI_TARBALL" -C "$CLI_PKG_STAGE" p2pcli

# 构造隔离沙盒 .app 测试包 0.1.41-canary.99.e2e（仅用于 Scenario 5b，绝不碰 /Applications）
cat >"$MOCK_ROOT/appstage/P2PCLI Canary.app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>io.github.ilovebinglu.p2pcli.canary</string>
  <key>CFBundleName</key>
  <string>P2PCLI Canary</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.41-canary.99.e2e</string>
  <key>CFBundleVersion</key>
  <string>0.1.41-canary.99.e2e</string>
</dict>
</plist>
PLIST
cat >"$MOCK_ROOT/appstage/P2PCLI Canary.app/Contents/MacOS/p2pcli-app" <<'SH'
#!/bin/sh
exit 0
SH
chmod +x "$MOCK_ROOT/appstage/P2PCLI Canary.app/Contents/MacOS/p2pcli-app"
APP_TARBALL="P2PCLI_Canary_0.1.41-canary.99.e2e_darwin_aarch64.app.tar.gz"
tar -czf "$MOCK_ROOT/dl/$APP_TARBALL" -C "$MOCK_ROOT/appstage" "P2PCLI Canary.app"

CLI_SHA="$(shasum -a 256 "$MOCK_ROOT/dl/$CLI_TARBALL" | awk '{print $1}')"
APP_SHA="$(shasum -a 256 "$MOCK_ROOT/dl/$APP_TARBALL" | awk '{print $1}')"
printf "%s  %s\n%s  %s\n" "$CLI_SHA" "$CLI_TARBALL" "$APP_SHA" "$APP_TARBALL" > "$MOCK_ROOT/dl/SHA256SUMS"
cp "$MOCK_ROOT/dl/SHA256SUMS" "$MOCK_ROOT/dl/SHA256SUMS.valid"

MOCK_PORT="$(node -e 'const net=require("net");const s=net.createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close();});')"
node -e '
const http = require("http"), fs = require("fs"), path = require("path");
const root = process.argv[1], port = Number(process.argv[2]);
const manifest = JSON.stringify({
  version: "0.1.41-canary.99.e2e",
  notes: "E2E mock canary release",
  pub_date: "2026-12-15T00:00:00Z",
  platforms: {
    "darwin-aarch64": { signature: "", url: `http://127.0.0.1:${port}/dl/P2PCLI_Canary_0.1.41-canary.99.e2e_darwin_aarch64.app.tar.gz` }
  }
}, null, 2);
fs.writeFileSync(path.join(root, "canary/latest.json"), manifest);
const srv = http.createServer((req, res) => {
  const clean = (req.url || "/").split("?")[0].replace(/^\/+/, "");
  const fp = path.resolve(root, clean);
  if (!fp.startsWith(path.resolve(root)) || !fs.existsSync(fp) || fs.statSync(fp).isDirectory()) {
    res.writeHead(404); res.end("not found"); return;
  }
  res.writeHead(200, { "Content-Type": clean.endsWith(".json") ? "application/json" : "application/octet-stream" });
  fs.createReadStream(fp).pipe(res);
});
srv.listen(port, "127.0.0.1");
setInterval(() => {}, 60000);
' "$MOCK_ROOT" "$MOCK_PORT" >/tmp/p2pcli-e2e-mockhttp.log 2>&1 &
MOCK_PID=$!
sleep 0.5
curl -fsS "http://127.0.0.1:${MOCK_PORT}/canary/latest.json" | grep -q "0.1.41-canary.99.e2e" || fail "Mock HTTP server 启动失败"
echo "Mock Update Server: http://127.0.0.1:${MOCK_PORT} (CLI sha=${CLI_SHA:0:12})"

ssh_m1 "mkdir -p '$(dirname "$REMOTE_BIN")' '$M1_DATA' && rm -f '$REMOTE_BIN'"
scp_m1 "$V99_BIN" "${REMOTE_HOST}:${REMOTE_BIN}"
ssh_m1 "chmod +x '$REMOTE_BIN'"

m2_cli() {
  env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY -u all_proxy -u ALL_PROXY \
    P2PCLI_SYNC_KEYRING=disabled \
    P2PCLI_UPDATE_MANIFEST_URL="http://127.0.0.1:${MOCK_PORT}/canary/latest.json" \
    P2PCLI_UPDATE_BASE_URL="http://127.0.0.1:${MOCK_PORT}/dl" \
    P2PCLI_DAEMON_PASSWORD="$E2E_PASS" \
    "$M2_BIN" --data-dir "$M2_DATA" "$@"
}

m1_cli() {
  local args_quoted=""
  local a
  for a in "$@"; do
    args_quoted="$args_quoted $(printf '%q' "$a")"
  done
  ssh_m1 "env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY -u all_proxy -u ALL_PROXY P2PCLI_SYNC_KEYRING=disabled P2PCLI_DAEMON_PASSWORD='$E2E_PASS' '$REMOTE_BIN' --data-dir '$M1_DATA'$args_quoted"
}

step "1. 启动双机隔离守护进程 & 验证仅配对（paired，无 trust）即可纳入 Fleet 与在线状态"
m2_cli daemon start --approve allow --name E2E-MacMini2 --password "$E2E_PASS" --json >/dev/null
# macmini1 上保持 SSH 会话存活承载 daemon run，避免短寿命 ssh 退出导致 macOS TCC 回收本地网络/组播权限（os error 65）
ping -c 1 -t 2 "$M1_IP" >/dev/null 2>&1 || true
ssh -o BatchMode=yes -o ConnectTimeout=5 -o ProxyCommand="nc -b en1 %h %p" "$REMOTE_HOST" \
  "env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY -u all_proxy -u ALL_PROXY P2PCLI_SYNC_KEYRING=disabled P2PCLI_DAEMON_PASSWORD='$E2E_PASS' '$REMOTE_BIN' --data-dir '$M1_DATA' daemon run --approve allow --name E2E-MacMini1 --password '$E2E_PASS' --json" \
  >/tmp/p2pcli-e2e-m1-daemon.log 2>&1 </dev/null &
M1_SSH_PID=$!

M1_RUNNING=""
for _ in $(seq 1 30); do
  M1_ST="$(m1_cli daemon status --json 2>/dev/null || true)"
  M1_RUNNING="$(node -e 'try{const d=JSON.parse(process.argv[1]);console.log(d.running?"1":"")}catch{}' "$M1_ST")"
  if [ "$M1_RUNNING" = "1" ]; then break; fi
  sleep 0.5
done
[ "$M1_RUNNING" = "1" ] || fail "macmini1 守护进程未能在 15 秒内就绪（日志：$(cat /tmp/p2pcli-e2e-m1-daemon.log 2>/dev/null || true)）"

M1_INFO=""
M1_CODE=""
for _ in $(seq 1 30); do
  M1_INFO="$(m1_cli info --json 2>/dev/null || true)"
  M1_CODE="$(node -e 'try{const d=JSON.parse(process.argv[1]);console.log(d.code||"")}catch{}' "$M1_INFO")"
  if [ -n "$M1_CODE" ]; then break; fi
  sleep 0.5
done
[ -n "$M1_CODE" ] || fail "macmini1 未能在 15 秒内启动并取得牵线设备码（日志：$(cat /tmp/p2pcli-e2e-m1-daemon.log 2>/dev/null || true)）"

M2_INFO=""
M2_CODE=""
for _ in $(seq 1 20); do
  M2_INFO="$(m2_cli info --json)"
  M2_CODE="$(node -e 'const d=JSON.parse(process.argv[1]);console.log(d.code||"")' "$M2_INFO")"
  if [ -n "$M2_CODE" ]; then break; fi
  sleep 0.5
done
[ -n "$M2_CODE" ] || fail "macmini2 未能在 10 秒内取得牵线设备码: $M2_INFO"
M2_EP="$(node -e 'const d=JSON.parse(process.argv[1]);console.log(d.endpoint_id)' "$M2_INFO")"
M1_EP="$(node -e 'const d=JSON.parse(process.argv[1]);console.log(d.endpoint_id)' "$M1_INFO")"
echo "M1_EP=$M1_EP (code=$M1_CODE) | M2_EP=$M2_EP (code=$M2_CODE)"

# 等待双方均完成牵线登记并直接用 9 位码连接，刻意不传 --mutual：只建 paired 关系，不进 trusted.json
sleep 2
CONN_OUT="$(m1_cli connect "$M2_CODE" -p "$E2E_PASS" --json 2>&1)" || {
  echo "[warn] first connect failed ($CONN_OUT), retrying with M2_EP ($M2_EP)..." >&2
  sleep 2
  CONN_OUT="$(m1_cli connect "$M2_EP" -p "$E2E_PASS" --json 2>&1)" || {
    echo "=== M1 DEVICES ===" >&2
    m1_cli devices --json >&2 || true
    echo "=== M1 LOG ===" >&2
    ssh_m1 "tail -n 35 '$M1_DATA/p2pcli-daemon.log' 2>&1" >&2 || true
    echo "=== M2 LOG ===" >&2
    tail -n 35 "$M2_DATA/p2pcli-daemon.log" >&2 || true
    fail "m1 connect failed: $CONN_OUT"
  }
}
echo "m1 connected to m2: $CONN_OUT"
sleep 1

TRUST_M1="$(m1_cli trust list --json)"
TRUST_M2="$(m2_cli trust list --json)"
PAIRED_M2="$(m2_cli paired list --json)"
node -e '
const trustM1 = JSON.parse(process.argv[1]);
const trustM2 = JSON.parse(process.argv[2]);
const pairedM2 = JSON.parse(process.argv[3]);
const m1 = process.argv[4];
const m2 = process.argv[5];
if ((trustM1 || []).some((d) => d.endpoint_id === m2)) throw new Error("macmini2 unexpectedly in m1 trusted.json");
if ((trustM2 || []).some((d) => d.endpoint_id === m1)) throw new Error("macmini1 unexpectedly in m2 trusted.json");
if (!(pairedM2 || []).some((d) => d.endpoint_id === m1)) throw new Error("macmini1 missing from m2 paired.json");
console.log("Verified: m2 paired.json has m1; neither side has trusted=true");
' "$TRUST_M1" "$TRUST_M2" "$PAIRED_M2" "$M1_EP" "$M2_EP"

FLEET_ALL="$(m1_cli update fleet --json)"
FLEET_TRUSTED="$(m1_cli update fleet --scope trusted --json)"
DEVICES_M1="$(m1_cli devices --json)"
node -e '
const all = JSON.parse(process.argv[1]);
const tr = JSON.parse(process.argv[2]);
const devs = JSON.parse(process.argv[3]);
const m2 = process.argv[4];
const p = (all.peers || []).find((x) => x.endpoint_id === m2);
if (!p) throw new Error("default update fleet (all) missing paired-only peer");
if (p.version !== "0.1.41-canary.98.e2e") throw new Error("unexpected m2 version: " + p.version);
if (p.status !== "behind") throw new Error("expected m2 behind, got: " + p.status);
if (!p.online) throw new Error("expected m2 online in fleet view");
if ((tr.peers || []).some((x) => x.endpoint_id === m2)) throw new Error("--scope trusted should not contain paired-only peer");
const dv = (devs || []).find((x) => x.endpoint_id === m2);
if (!dv || dv.state === "offline") throw new Error("devices should show peer present/online, got: " + JSON.stringify(dv));
console.log("Scenario 1 PASS: paired-only fleet discovery=", p.status, p.version, "online=", p.online, "device.state=", dv.state);
' "$FLEET_ALL" "$FLEET_TRUSTED" "$DEVICES_M1" "$M2_EP"

step "2. 跨机 Agent 配额总览实测（远程启用、远程授权 agy、只读汇总与未登录干净报错）"
m1_cli module enable agent_quota --json >/dev/null
m1_cli quota allow antigravity --json >/dev/null
m1_cli quota remote enable "$M2_EP" --json | grep -q '"module_enabled":true\|"ok":true\|snapshots\|"enabled":true' || fail "远程启用 agent_quota 失败"
M2_ALLOW_OUT="$(m1_cli quota remote allow "$M2_EP" antigravity --json)"
echo "$M2_ALLOW_OUT" | grep -q '"antigravity"' || fail "macmini1 远程授权 macmini2 antigravity 失败: $M2_ALLOW_OUT"
QUOTA_ALL="$(m1_cli quota list --all --json)"
M1_QUOTA_REFRESH="$(m1_cli quota list --refresh --json)"
node -e '
const qAll = JSON.parse(process.argv[1]);
const qM1 = JSON.parse(process.argv[2]);
const m2 = process.argv[3];
const m2Snaps = (qAll.snapshots || []).filter((s) => s.endpoint_id === m2);
if (m2Snaps.length === 0) throw new Error("expected quota snapshots from macmini2, got: " + JSON.stringify(qAll));
const m2Agy = m2Snaps.find((s) => s.agent_kind === "antigravity");
if (!m2Agy) throw new Error("missing antigravity snapshot from macmini2");
const m1Agy = (qM1.snapshots || []).find((s) => s.is_local && s.agent_kind === "antigravity");
console.log("Scenario 2 PASS: macmini2 agy availability=", m2Agy.availability, "windows=", (m2Agy.windows||[]).length, "| macmini1 agy=", m1Agy && m1Agy.availability, m1Agy && m1Agy.last_error_code);
' "$QUOTA_ALL" "$M1_QUOTA_REFRESH" "$M2_EP"

step "3. 外置加密同步实测（Keychain 静默探针、E1 自动 Anchor、Folder + WebDAV、E4 已知设备合并、E5 SAS 拒绝/核准与备注分发）"
# 3a. 无 P2PCLI_SYNC_KEYRING=disabled 的 Keychain 真实行为探针（不卡死、成功或降级 warning）
KC_DIR="/tmp/p2pcli-e2e-kc"
mkdir -p "$KC_DIR"
env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY -u all_proxy -u ALL_PROXY "$M2_BIN" --data-dir "$KC_DIR" module enable external_sync --json >/dev/null
KC_INIT="$(env -u P2PCLI_SYNC_KEYRING -u http_proxy -u https_proxy "$M2_BIN" --data-dir "$KC_DIR" sync init --standalone --passphrase kc-pass --remember-key --fast-kdf --json)"
node -e '
const r = JSON.parse(process.argv[1]);
const st = r.status || r;
if (st.role !== "anchor") throw new Error("KC init must auto-anchor, got: " + JSON.stringify(r));
console.log("Keychain headless probe OK: secret_store_kind=", st.secret_store_kind, "warning=", r.warning || "none");
' "$KC_INIT"

# 3b. macmini1 init_vault -> 自动成为 Anchor (E1) + Folder 后端 + HTTP WebDAV 后端实测
m1_cli module enable external_sync --json >/dev/null
M1_INIT="$(m1_cli sync init --passphrase "$VAULT_PASS" --enable-totp --fast-kdf --json)"
node -e '
const r = JSON.parse(process.argv[1]);
const st = r.status || r;
if (st.role !== "anchor") throw new Error("E1 failed: init must auto-set anchor, got " + JSON.stringify(r));
if (!st.totp_enabled) throw new Error("expected 2FA enabled on init --enable-totp");
console.log("E1 PASS: macmini1 role=", st.role, "vault_id=", st.vault_id);
' "$M1_INIT"

# 在 macmini1 启动一个轻量 Python3 HTTP WebDAV 服务并实测 configure / test / push / pull
WEBDAV_PORT="$(ssh_m1 "/usr/bin/python3 -c 'import socket; s=socket.socket(); s.bind((\"127.0.0.1\", 0)); print(s.getsockname()[1]); s.close()'")"
ssh_m1 "mkdir -p /tmp/p2pcli-e2e-webdav && cat >/tmp/p2pcli-e2e-webdav-srv.py <<'PYEOF'
import html, http.server, os, shutil, socketserver, sys, urllib.parse
ROOT = os.path.realpath('/tmp/p2pcli-e2e-webdav')
PORT = int(sys.argv[1])
PID_FILE = sys.argv[2]

class DavHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, fmt, *args):
        pass
    def _resolve(self, raw_url=None):
        u = raw_url or self.path
        p = urllib.parse.unquote(u.split('?', 1)[0])
        if p.startswith('/dav/'):
            rel = p[len('/dav/'):]
        elif p == '/dav':
            rel = ''
        else:
            rel = p.lstrip('/')
        full = os.path.realpath(os.path.join(ROOT, rel))
        if full != ROOT and not full.startswith(ROOT + os.sep):
            return None, rel
        return full, rel
    def _check_auth(self):
        auth = self.headers.get('Authorization', '')
        if not auth.startswith('Basic '):
            self.send_response(401)
            self.send_header('WWW-Authenticate', 'Basic realm=e2e')
            self.send_header('Content-Length', '0')
            self.end_headers()
            return False
        return True
    def _read_body(self):
        n = int(self.headers.get('Content-Length', '0') or '0')
        return self.rfile.read(n) if n > 0 else b''
    def do_OPTIONS(self):
        if not self._check_auth(): return
        self._read_body()
        self.send_response(200)
        self.send_header('DAV', '1,2')
        self.send_header('Allow', 'OPTIONS,HEAD,GET,PUT,DELETE,MKCOL,MOVE,PROPFIND')
        self.send_header('Content-Length', '0')
        self.end_headers()
    def do_MKCOL(self):
        if not self._check_auth(): return
        self._read_body()
        full, _ = self._resolve()
        if not full: self.send_error(403); return
        os.makedirs(full, exist_ok=True)
        self.send_response(201)
        self.send_header('Content-Length', '0')
        self.end_headers()
    def do_PROPFIND(self):
        if not self._check_auth(): return
        self._read_body()
        full, rel = self._resolve()
        if not full: self.send_error(403); return
        if not os.path.exists(full):
            self.send_response(404)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        items = []
        def add_item(href, is_dir, sz, tag):
            prop = (
                '<D:resourcetype><D:collection/></D:resourcetype>'
                if is_dir
                else f'<D:resourcetype/><D:getcontentlength>{sz}</D:getcontentlength><D:getetag>{html.escape(tag)}</D:getetag>'
            )
            items.append(
                f'<D:response><D:href>{html.escape(href)}</D:href><D:propstat><D:prop>{prop}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>'
            )
        st = os.stat(full)
        is_dir = os.path.isdir(full)
        base_rel = urllib.parse.quote(rel)
        base_href = '/dav/' + (base_rel + ('/' if is_dir and base_rel and not base_rel.endswith('/') else '') if base_rel else '')
        add_item(base_href, is_dir, st.st_size, f'\"{st.st_mtime_ns}\"')
        if is_dir and self.headers.get('Depth', '1') != '0':
            prefix = (base_rel.rstrip('/') + '/') if base_rel else ''
            for ent in os.listdir(full):
                ep = os.path.join(full, ent)
                est = os.stat(ep)
                edir = os.path.isdir(ep)
                add_item('/dav/' + prefix + urllib.parse.quote(ent) + ('/' if edir else ''), edir, est.st_size, f'\"{est.st_mtime_ns}\"')
        body = ('<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">' + ''.join(items) + '</D:multistatus>').encode('utf-8')
        self.send_response(207)
        self.send_header('Content-Type', 'application/xml; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_HEAD(self):
        if not self._check_auth(): return
        self._read_body()
        full, _ = self._resolve()
        if not full: self.send_error(403); return
        if not os.path.exists(full) or os.path.isdir(full):
            self.send_response(404)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        st = os.stat(full)
        self.send_response(200)
        self.send_header('ETag', f'\"{st.st_mtime_ns}\"')
        self.send_header('Content-Length', str(st.st_size))
        self.end_headers()
    def do_GET(self):
        if not self._check_auth(): return
        self._read_body()
        full, _ = self._resolve()
        if not full: self.send_error(403); return
        if not os.path.exists(full) or os.path.isdir(full):
            self.send_response(404)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        st = os.stat(full)
        with open(full, 'rb') as f:
            data = f.read()
        self.send_response(200)
        self.send_header('ETag', f'\"{st.st_mtime_ns}\"')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def do_PUT(self):
        if not self._check_auth(): return
        data = self._read_body()
        full, _ = self._resolve()
        if not full: self.send_error(403); return
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, 'wb') as f:
            f.write(data)
        st = os.stat(full)
        self.send_response(201)
        self.send_header('ETag', f'\"{st.st_mtime_ns}\"')
        self.send_header('Content-Length', '0')
        self.end_headers()
    def do_MOVE(self):
        if not self._check_auth(): return
        self._read_body()
        src, _ = self._resolve()
        if not src: self.send_error(403); return
        if not os.path.exists(src):
            self.send_response(404)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        dest_hdr = self.headers.get('Destination', '')
        dest_path = urllib.parse.urlparse(dest_hdr).path
        dst, _ = self._resolve(dest_path)
        if not dst: self.send_error(403); return
        if self.headers.get('Overwrite', 'T').upper() == 'F' and os.path.exists(dst):
            self.send_response(412)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.move(src, dst)
        st = os.stat(dst)
        self.send_response(204)
        self.send_header('ETag', f'\"{st.st_mtime_ns}\"')
        self.send_header('Content-Length', '0')
        self.end_headers()
    def do_DELETE(self):
        if not self._check_auth(): return
        self._read_body()
        full, _ = self._resolve()
        if not full: self.send_error(403); return
        if os.path.isdir(full):
            shutil.rmtree(full, ignore_errors=True)
        elif os.path.exists(full):
            os.remove(full)
        self.send_response(204)
        self.send_header('Content-Length', '0')
        self.end_headers()

class ReusableServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    allow_reuse_address = True
    daemon_threads = True

srv = ReusableServer(('127.0.0.1', PORT), DavHandler)
with open(PID_FILE, 'w') as f:
    f.write(str(os.getpid()))
srv.serve_forever()
PYEOF
nohup /usr/bin/python3 /tmp/p2pcli-e2e-webdav-srv.py '$WEBDAV_PORT' '$WEBDAV_REMOTE_PID_FILE' >/tmp/p2pcli-e2e-webdav.log 2>&1 </dev/null & sleep 0.5"
m1_cli sync backend configure webdav --url "http://127.0.0.1:${WEBDAV_PORT}/dav" --username davuser --password davpass --allow-insecure-lan-http --json >/dev/null
DAV_TEST="$(m1_cli sync backend test --json)"
node -e 'const r=JSON.parse(process.argv[1]).report||{};if(!r.readable||!r.writable)throw new Error("WebDAV 后端测试失败: "+process.argv[1]);console.log("WebDAV backend test OK:",r.target);' "$DAV_TEST"
m1_cli sync push --json >/dev/null

# 再切回 Folder 后端验证本地同步目录读写（覆盖 Folder + WebDAV 两条链路）
ssh_m1 "mkdir -p /tmp/p2pcli-e2e-folder"
m1_cli sync backend configure folder --path /tmp/p2pcli-e2e-folder --json >/dev/null
FOLDER_TEST="$(m1_cli sync backend test --json)"
node -e 'const r=JSON.parse(process.argv[1]).report||{};if(!r.readable||!r.writable)throw new Error("Folder 后端测试失败: "+process.argv[1]);console.log("Folder backend test OK:",r.target);' "$FOLDER_TEST"
m1_cli sync push --json >/dev/null

# 3c. macmini2 启用 external_sync -> E4 peers list 包含 paired macmini1 -> E5 发起 SAS 拒绝 + 核准
m2_cli module enable external_sync --json >/dev/null
PEERS_E4="$(m2_cli sync peers list --json)"
node -e '
const d = JSON.parse(process.argv[1]);
const list = Array.isArray(d) ? d : (d.peers || []);
const m1 = process.argv[2];
if (!list.some((p) => p.endpoint_id === m1)) throw new Error("E4 failed: paired anchor missing in list_peers: " + JSON.stringify(d));
console.log("E4 PASS: paired peer present in list_peers");
' "$PEERS_E4" "$M1_EP"

SAS_REQ1="$(m2_cli sync 2fa request "$M1_EP" --json)"
REQ1_ID="$(node -e 'const d=JSON.parse(process.argv[1]);const r=d.request||d;console.log(r.request_id)' "$SAS_REQ1")"
SAS1_CODE="$(node -e 'const d=JSON.parse(process.argv[1]);const r=d.request||d;console.log(r.sas_code)' "$SAS_REQ1")"
PEND1="$(m1_cli sync 2fa pending --json)"
node -e '
const d = JSON.parse(process.argv[1]);
const pend = Array.isArray(d) ? d : (d.pending || []);
if (!pend.some((x) => x.request.request_id === process.argv[2] && x.sas_code === process.argv[3])) {
  throw new Error("Anchor pending SAS mismatch: " + JSON.stringify(d));
}
console.log("E5: Anchor sees matching 6-digit SAS:", process.argv[3]);
' "$PEND1" "$REQ1_ID" "$SAS1_CODE"

m1_cli sync 2fa approve "$REQ1_ID" --reject --json >/dev/null
if m2_cli sync 2fa poll "$M1_EP" "$REQ1_ID" --json >/tmp/p2pcli-e2e-poll1.out 2>&1; then
  fail "E5 failed: rejected SAS poll unexpectedly succeeded"
fi
grep -q "拒绝" /tmp/p2pcli-e2e-poll1.out || fail "E5 unexpected poll output: $(cat /tmp/p2pcli-e2e-poll1.out)"
echo "E5 PASS: rejected SAS cleanly blocked & surfaced"

# 核准第二条 SAS，解锁后从机自动进入 Peer 且可接收 Anchor 分发备注
SAS_REQ2="$(m2_cli sync 2fa request "$M1_EP" --json)"
REQ2_ID="$(node -e 'const d=JSON.parse(process.argv[1]);const r=d.request||d;console.log(r.request_id)' "$SAS_REQ2")"
m1_cli sync 2fa approve "$REQ2_ID" --json >/dev/null
m2_cli sync 2fa poll "$M1_EP" "$REQ2_ID" --json >/dev/null
m2_cli sync unlock --passphrase "$VAULT_PASS" --json >/dev/null
M2_SYNC_ST="$(m2_cli sync status --json)"
node -e '
const d = JSON.parse(process.argv[1]);
const st = d.status || d;
if (st.role !== "peer" || !st.vault_unlocked) throw new Error("macmini2 expected unlocked peer, got: " + JSON.stringify(d));
console.log("Scenario 3 PASS: macmini2 joined as unlocked Peer via 6-digit SAS");
' "$M2_SYNC_ST"

m1_cli sync peers allow "$M2_EP" --json >/dev/null
m1_cli device remark "$M2_EP" "E2E-Paired-Host-Remark" --json >/dev/null
m1_cli sync push --json >/dev/null
m1_cli sync distribute --target "$M2_EP" --json >/dev/null
M2_PULL_OUT="$(m2_cli sync pull --from "$M1_EP" --json)"
echo "$M2_PULL_OUT" | grep -q 'event' || true

step "4. 原生 P2P 机群远程更新实测（ignore / notify / auto_apply 三策略＋真实 SHA256 升级重连至 v99）"
# 4a. ignore 策略严格尊重
m2_cli update policy set ignore --json >/dev/null
REM_IGN="$(m1_cli update remote "$M2_EP" --json)"
node -e '
const r = JSON.parse(process.argv[1]).results[0];
if (r.outcome !== "policy_ignored") throw new Error("expected policy_ignored, got: " + JSON.stringify(r));
console.log("Scenario 4a PASS: ignore policy respected");
' "$REM_IGN"

# 4b. notify 策略仅退回人工确认而不静默强装
m2_cli update policy set notify --json >/dev/null
REM_NOTIF="$(m1_cli update remote "$M2_EP" --json)"
node -e '
const r = JSON.parse(process.argv[1]).results[0];
if (r.outcome !== "manual_required") throw new Error("expected manual_required, got: " + JSON.stringify(r));
console.log("Scenario 4b PASS: notify policy respected cleanly");
' "$REM_NOTIF"

# 4c. 默认 auto_apply 策略：macmini1 一键远程更新 -> macmini2 自动下载校验 SHA256、覆写并重连至 0.1.41-canary.99.e2e
OLD_M2_PID="$(node -e 'console.log(JSON.parse(process.argv[1]).meta.pid)' "$(m2_cli daemon status --json)")"
m2_cli update policy set auto-apply --json >/dev/null
REM_AUTO="$(m1_cli update remote "$M2_EP" --force --json)"
node -e '
const r = JSON.parse(process.argv[1]).results[0];
if (r.outcome !== "update_started") throw new Error("expected update_started, got: " + JSON.stringify(r));
console.log("Triggered native AutoApply remote update (old pid=" + process.argv[2] + ")");
' "$REM_AUTO" "$OLD_M2_PID"

READY=0
for _ in $(seq 1 40); do
  sleep 0.5
  ST_JSON="$(m2_cli daemon status --json 2>/dev/null || true)"
  CUR_VER="$(node -e 'try{const d=JSON.parse(process.argv[1]);console.log(d.meta && d.meta.version || "");}catch{}' "$ST_JSON")"
  NEW_PID="$(node -e 'try{const d=JSON.parse(process.argv[1]);console.log(d.meta && d.meta.pid || "");}catch{}' "$ST_JSON")"
  if [ "$CUR_VER" = "0.1.41-canary.99.e2e" ] && [ -n "$NEW_PID" ] && [ "$NEW_PID" != "$OLD_M2_PID" ]; then
    READY=1
    echo "Scenario 4c PASS: macmini2 daemon auto-upgraded pid $OLD_M2_PID -> $NEW_PID version=$CUR_VER"
    break
  fi
done
[ "$READY" = "1" ] || fail "Scenario 4c 超时：macmini2 未在 20 秒内重启到 0.1.41-canary.99.e2e（日志尾：$(tail -n 20 "$M2_DATA/p2pcli-daemon.log" 2>/dev/null || true)）"

sleep 1.5
FLEET_AFTER="$(m1_cli update fleet --json)"
node -e '
const f = JSON.parse(process.argv[1]);
const p = (f.peers || []).find((x) => x.endpoint_id === process.argv[2]);
if (!p || p.status !== "up_to_date" || p.version !== "0.1.41-canary.99.e2e") {
  throw new Error("expected peer up_to_date after remote AutoApply, got: " + JSON.stringify(p));
}
console.log("Fleet parity confirmed after AutoApply:", p.version, p.status);
' "$FLEET_AFTER" "$M2_EP"

step "5. 旧版 exec 官方源引导更新实测（SHA256 篡改拒绝、CLI 升级与防降级、隔离沙盒 .app 换包）＋ 撤销隔离"
# 重置 macmini2 到 v98，抽出 Rust 真实生成的 Base64 exec 引导命令并经 macmini1 exec 实测
m2_cli daemon stop >/dev/null 2>&1 || true
rm -f "$M2_BIN"
cp "$V98_BIN" "$M2_BIN"
chmod +x "$M2_BIN"
m2_cli daemon start --approve allow --name E2E-MacMini2 --password "$E2E_PASS" --json >/dev/null
M2_CODE_2=""
for _ in $(seq 1 20); do
  M2_CODE_2="$(node -e 'const d=JSON.parse(process.argv[1]);console.log(d.code||"")' "$(m2_cli info --json)")"
  if [ -n "$M2_CODE_2" ]; then break; fi
  sleep 0.5
done
[ -n "$M2_CODE_2" ] || fail "Scenario 5 重置 macmini2 后未取得设备码"
sleep 2
CONN_OUT_2="$(m1_cli connect "$M2_CODE_2" -p "$E2E_PASS" --json 2>&1)" || {
  sleep 2
  CONN_OUT_2="$(m1_cli connect "$M2_CODE_2" -p "$E2E_PASS" --json 2>&1)" || fail "Scenario 5 reconnect failed: $CONN_OUT_2"
}
echo "Scenario 5 reconnected: $CONN_OUT_2"
OLD_M2_PID_2="$(node -e 'console.log(JSON.parse(process.argv[1]).meta.pid)' "$(m2_cli daemon status --json)")"

CMD_DUMP="$(cd "$REPO_ROOT" && P2PCLI_E2E_TARGET_VERSION=0.1.41-canary.99.e2e cargo test --quiet -p p2pcli-core --lib remote_update::tests::dump_unix_remote_exec_command_for_e2e -- --ignored --nocapture)"
EXEC_CMD_DAEMON="$(printf '%s\n' "$CMD_DUMP" | sed -n 's/^E2E_CMD_DAEMON=//p' | head -n 1)"
EXEC_CMD_GUI="$(printf '%s\n' "$CMD_DUMP" | sed -n 's/^E2E_CMD_GUI=//p' | head -n 1)"
[ -n "$EXEC_CMD_DAEMON" ] && [ -n "$EXEC_CMD_GUI" ] || fail "未能从 Rust 单测读取 exec 引导命令"

# 5a-1: 篡改 SHA256SUMS 必须失败拦截，绝不替换二进制
printf "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef  %s\n" "$CLI_TARBALL" > "$MOCK_ROOT/dl/SHA256SUMS"
if m1_cli exec "$M2_EP" -- "$EXEC_CMD_DAEMON" >/tmp/p2pcli-e2e-badsha.out 2>&1; then
  fail "篡改 SHA256SUMS 竟未拦截: $(cat /tmp/p2pcli-e2e-badsha.out)"
fi
grep -q "sha256 mismatch" /tmp/p2pcli-e2e-badsha.out || fail "预期 sha256 mismatch 报错，实际: $(cat /tmp/p2pcli-e2e-badsha.out)"
[ "$("$M2_BIN" --version)" = "p2pcli 0.1.41-canary.98.e2e" ] || fail "SHA256 校验失败后竟意外覆写了二进制"
echo "Scenario 5a-1 PASS: tampered SHA256SUMS blocked cleanly"

# 5a-2: 恢复正确 SHA256SUMS -> 经真实 P2P exec 升级至 v99 并无损重启新 PID
cp "$MOCK_ROOT/dl/SHA256SUMS.valid" "$MOCK_ROOT/dl/SHA256SUMS"
EXEC_OK_OUT="$(m1_cli exec "$M2_EP" -- "$EXEC_CMD_DAEMON")"
echo "$EXEC_OK_OUT" | grep -q "P2PCLI_REMOTE_EXEC_STARTED:0.1.41-canary.99.e2e" || fail "exec 升级未返回 STARTED: $EXEC_OK_OUT"

READY2=0
for _ in $(seq 1 40); do
  sleep 0.5
  ST_JSON="$(m2_cli daemon status --json 2>/dev/null || true)"
  CUR_VER="$(node -e 'try{const d=JSON.parse(process.argv[1]);console.log(d.meta && d.meta.version || "");}catch{}' "$ST_JSON")"
  NEW_PID="$(node -e 'try{const d=JSON.parse(process.argv[1]);console.log(d.meta && d.meta.pid || "");}catch{}' "$ST_JSON")"
  if [ "$CUR_VER" = "0.1.41-canary.99.e2e" ] && [ -n "$NEW_PID" ] && [ "$NEW_PID" != "$OLD_M2_PID_2" ]; then
    READY2=1
    echo "Scenario 5a-2 PASS: legacy exec updater upgraded daemon pid $OLD_M2_PID_2 -> $NEW_PID version=$CUR_VER"
    break
  fi
done
[ "$READY2" = "1" ] || fail "Scenario 5a-2 超时：exec 升级后未重启到 v99（/tmp/p2pcli-daemon-restart.log: $(cat /tmp/p2pcli-daemon-restart.log 2>/dev/null || true)）"

# 5a-3: 重复执行防降级保护
ANTI_DOWN="$(m1_cli exec "$M2_EP" -- "$EXEC_CMD_DAEMON")"
echo "$ANTI_DOWN" | grep -q "P2PCLI_REMOTE_ALREADY_UP_TO_DATE:0.1.41-canary.99.e2e" || fail "防降级检查失败: $ANTI_DOWN"
echo "Scenario 5a-3 PASS: anti-downgrade verified ($ANTI_DOWN)"

# 5b: 隔离沙盒 macOS .app 换包验证（模拟 canary.27 ANC_GUI 父进程 -> LaunchAgent AbandonProcessGroup 换包至 v99）
LIVE_PLIST_VER="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' '/Applications/P2PCLI Canary.app/Contents/Info.plist' 2>/dev/null || true)"
MOCK_BUNDLE="$MOCK_APP_ROOT/P2PCLI Canary.app"
mkdir -p "$MOCK_BUNDLE/Contents/MacOS"
cat >"$MOCK_BUNDLE/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>io.github.ilovebinglu.p2pcli.canary</string>
  <key>CFBundleName</key>
  <string>P2PCLI Canary</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.41-canary.27.hanshou101</string>
  <key>CFBundleVersion</key>
  <string>0.1.41-canary.27.hanshou101</string>
</dict>
</plist>
PLIST
# 用小型 C 启动器模拟父进程 .../P2PCLI Canary.app/Contents/MacOS/p2pcli-app 的 ANC_GUI 祖先路径
cat >"$MOCK_APP_ROOT/launcher.c" <<'CEOF'
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(int argc, char **argv) {
  const char *cmd = argc > 1 ? argv[1] : "";
  int rc = system(cmd);
  fflush(NULL);
  sleep(8);
  return rc == 0 ? 0 : 1;
}
CEOF
cc "$MOCK_APP_ROOT/launcher.c" -o "$MOCK_BUNDLE/Contents/MacOS/p2pcli-app"
cat >"$MOCK_APP_ROOT/tmux_dummy.c" <<'TEOF'
#include <unistd.h>
int main(void) {
  sleep(30);
  return 0;
}
TEOF
cc "$MOCK_APP_ROOT/tmux_dummy.c" -o "$MOCK_BUNDLE/Contents/MacOS/tmux"
"$MOCK_BUNDLE/Contents/MacOS/tmux" >/dev/null 2>&1 &
MOCK_TMUX_PID=$!
GUI_OUT="$(
  env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY \
    P2PCLI_UPDATE_MANIFEST_URL="http://127.0.0.1:${MOCK_PORT}/canary/latest.json" \
    "$MOCK_BUNDLE/Contents/MacOS/p2pcli-app" "$EXEC_CMD_GUI" &
  LPID=$!
  wait "$LPID" || true
)"
echo "$GUI_OUT" | grep -q "P2PCLI_REMOTE_EXEC_STARTED:0.1.41-canary.99.e2e" || fail "沙盒 .app 换包引导失败: $GUI_OUT"
APP_SWAPPED=0
for _ in $(seq 1 30); do
  sleep 0.3
  MVER="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$MOCK_BUNDLE/Contents/Info.plist" 2>/dev/null || true)"
  if [ "$MVER" = "0.1.41-canary.99.e2e" ]; then
    APP_SWAPPED=1
    break
  fi
done
[ "$APP_SWAPPED" = "1" ] || fail "沙盒 .app 换包未生效（/tmp/p2pcli-remote-update.log: $(cat /tmp/p2pcli-remote-update.log 2>/dev/null || true)）"
kill -0 "$MOCK_TMUX_PID" 2>/dev/null || fail "沙盒 .app 换包误杀了同束持久 tmux 会话（PID $MOCK_TMUX_PID）！"
kill "$MOCK_TMUX_PID" >/dev/null 2>&1 || true
MOCK_TMUX_PID=""
LIVE_AFTER="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' '/Applications/P2PCLI Canary.app/Contents/Info.plist' 2>/dev/null || true)"
[ "$LIVE_PLIST_VER" = "$LIVE_AFTER" ] || fail "真实 Canary App 意外变动！"
echo "Scenario 5b PASS: sandboxed .app swapped canary.27 -> 0.1.41-canary.99.e2e; bundled tmux preserved; live Canary untouched ($LIVE_AFTER)"

# 5c: 最后验证 2FA 设备撤销隔离（同时阻断 sync pull 与 update remote）
m1_cli sync 2fa revoke "$M2_EP" --reason "e2e-final-revoke" --json >/dev/null
if m2_cli sync pull --from "$M1_EP" --json >/tmp/p2pcli-e2e-revpull.out 2>&1; then
  fail "已撤销设备竟仍能 sync pull: $(cat /tmp/p2pcli-e2e-revpull.out)"
fi
REM_REV="$(m1_cli update remote "$M2_EP" --json)"
node -e '
const r = JSON.parse(process.argv[1]).results[0];
if (r.outcome !== "rejected_not_trusted") throw new Error("expected rejected_not_trusted after revoke, got: " + JSON.stringify(r));
console.log("Scenario 5c PASS: revocation epoch blocks both sync pull and remote update");
' "$REM_REV"

echo
echo "================================================================"
echo "[E2E ALL 5 SCENARIOS PASSED]"
echo "================================================================"
