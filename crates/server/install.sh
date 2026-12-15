#!/usr/bin/env bash
# P2PCLI 牵线与嵌入式中继服务器一键安装、升级、卸载。Linux + systemd，root 运行：
#
#   仅牵线：
#     curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh | sudo bash
#
#   牵线 + 自建中继一体化（无域名自动择优 sslip.io ACME 或纯 IP 自签 + 指纹钉选）：
#     curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh | sudo bash -s -- --with-relay
#
# 已经装过再跑一次就是升级：只换程序、重启，原来的服务配置不动；传了安装参数才按这次的参数重写配置。
set -euo pipefail

REPO="${P2PCLI_REPO:-ILoveBingLu/P2PCLI}"
BIN=/opt/p2pcli/p2pcli-server
UNIT=/etc/systemd/system/p2pcli-server.service
# systemd 的 DynamicUser 实际把数据放在 /var/lib/private/p2pcli-server，这里是它的链接
DATA=/var/lib/p2pcli-server

usage() {
  cat <<'EOF'
P2PCLI 牵线与自建中继服务器一键安装（Linux + systemd，root 运行）

通用参数：
  --port 端口               牵线 UDP 端口，默认 7788
  --ws-port 端口            另开明文 WebSocket 入口（给本机反代或 CDN 回源），默认不开
  --public-ip IP            手动指定公网 IP（不填则自动探测）
  --version 版本            装指定版本，例如 0.1.0，默认装最新
  --mirror 前缀             GitHub 下载慢时加代理前缀
  --uninstall               停服务、删程序；数据保留，加 --purge 一起删
  -h, --help                显示这段说明

嵌入式中继参数（启用后同进程同时跑牵线 + iroh-relay）：
  --with-relay              开启嵌入式自建中继
  --relay-only              仅开启中继，不启用牵线服务（隐含 --with-relay）
  --relay-mode 模式         无域名/证书方案：auto | sslip | nip | domain | self-signed（默认 auto）
                              - auto：有 --relay-domain 用 ACME；无域名且 443 空闲则尝试 sslip.io ACME，否则自动降级 self-signed (8443)
                              - sslip / nip：用公网 IP 自动映射 *.sslip.io / *.nip.io 并申请 Let's Encrypt 证书
                              - self-signed：纯 IP 自签证书 + SHA-256 指纹钉选（8443 端口，不占 80/443）
                              - domain：配合 --relay-domain 为自有域名签发 Let's Encrypt 证书
  --relay-domain 域名       自有域名（--relay-mode domain）
  --relay-acme-email 邮箱   Let's Encrypt 联系邮箱（可选）
  --relay-https-port 端口   中继 HTTPS 端口（ACME 默认 443，自签默认 8443）
  --relay-http-port 端口    中继 HTTP 端口（默认 0 即自适应；设为 80 可供 HTTP 探测）
  --relay-quic-port 端口    中继 QUIC UDP 端口（默认 7842，设为 0 关闭）
  --relay-token 令牌        自定义接入 Token（默认自动生成高强度随机 Token 并持久化）
  --relay-no-auth           关闭 Token 鉴权（不建议在公网使用）
  --relay-name 名称         节点分享口令里的显示名称
  --relay-max-conns 数量    最大同时连接数（默认 64，0 表示不限制）
  --relay-max-screen-mbps N 远程画面建议最高码率（Mbps，可选）
  --relay-no-screen         仅放行终端流量，禁用中继画面（screen=0）
EOF
}

die() { echo "错误：$*" >&2; exit 1; }
say() { echo "==> $*"; }
is_port() { [[ "$1" =~ ^[0-9]+$ ]] && [ "$1" -ge 1 ] && [ "$1" -le 65535 ]; }
is_port_or_zero() { [[ "$1" =~ ^[0-9]+$ ]] && [ "$1" -ge 0 ] && [ "$1" -le 65535 ]; }
is_uint() { [[ "$1" =~ ^[0-9]+$ ]]; }

systemd_quote() {
  local s="$1"
  s=${s//\\/\\\\}
  s=${s//\"/\\\"}
  printf '"%s"' "$s"
}

port_free() {
  local p="$1"
  if command -v ss >/dev/null 2>&1; then
    ! ss -ltnH "sport = :$p" 2>/dev/null | grep -q .
  elif command -v lsof >/dev/null 2>&1; then
    ! lsof -iTCP:"$p" -sTCP:LISTEN -Pn >/dev/null 2>&1
  else
    return 0
  fi
}

port=7788
ws_port=""
public_ip=""
version=""
mirror=""
uninstall=0
purge=0
reconfigure=0

with_relay=0
relay_only=0
relay_mode="auto"
relay_domain=""
relay_acme_email=""
relay_https_port=""
relay_http_port=""
relay_quic_port=7842
relay_token=""
relay_no_auth=0
relay_name=""
relay_max_conns=64
relay_max_screen_mbps=""
relay_no_screen=0

while [ $# -gt 0 ]; do
  case "$1" in
    --port) is_port "${2:-}" || die "--port 后面要写 1-65535 的端口"; port=$2; reconfigure=1; shift 2 ;;
    --ws-port) is_port "${2:-}" || die "--ws-port 后面要写 1-65535 的端口"; ws_port=$2; reconfigure=1; shift 2 ;;
    --public-ip) [ -n "${2:-}" ] || die "--public-ip 不能为空"; public_ip=$2; reconfigure=1; shift 2 ;;
    --with-relay) with_relay=1; reconfigure=1; shift ;;
    --relay-only) with_relay=1; relay_only=1; reconfigure=1; shift ;;
    --relay-mode)
      case "${2:-}" in
        auto|sslip|nip|domain|self-signed) relay_mode=$2; with_relay=1; reconfigure=1; shift 2 ;;
        *) die "--relay-mode 必须是 auto | sslip | nip | domain | self-signed" ;;
      esac ;;
    --relay-domain) [ -n "${2:-}" ] || die "--relay-domain 不能为空"; relay_domain=$2; with_relay=1; reconfigure=1; shift 2 ;;
    --relay-acme-email) [ -n "${2:-}" ] || die "--relay-acme-email 不能为空"; relay_acme_email=$2; reconfigure=1; shift 2 ;;
    --relay-https-port) is_port "${2:-}" || die "--relay-https-port 后面要写 1-65535 的端口"; relay_https_port=$2; with_relay=1; reconfigure=1; shift 2 ;;
    --relay-http-port) is_port_or_zero "${2:-}" || die "--relay-http-port 后面要写 0-65535 的端口"; relay_http_port=$2; with_relay=1; reconfigure=1; shift 2 ;;
    --relay-quic-port) is_port_or_zero "${2:-}" || die "--relay-quic-port 后面要写 0-65535 的端口"; relay_quic_port=$2; with_relay=1; reconfigure=1; shift 2 ;;
    --relay-token) [ -n "${2:-}" ] || die "--relay-token 不能为空"; relay_token=$2; with_relay=1; reconfigure=1; shift 2 ;;
    --relay-no-auth) relay_no_auth=1; with_relay=1; reconfigure=1; shift ;;
    --relay-name) [ -n "${2:-}" ] || die "--relay-name 不能为空"; relay_name=$2; with_relay=1; reconfigure=1; shift 2 ;;
    --relay-max-conns) is_uint "${2:-}" || die "--relay-max-conns 必须是非负整数"; relay_max_conns=$2; reconfigure=1; shift 2 ;;
    --relay-max-screen-mbps) is_port "${2:-}" || die "--relay-max-screen-mbps 必须是正整数"; relay_max_screen_mbps=$2; reconfigure=1; shift 2 ;;
    --relay-no-screen) relay_no_screen=1; reconfigure=1; shift ;;
    --version) [ -n "${2:-}" ] || die "--version 后面要写版本，例如 0.1.0"; version=${2#server-v}; version=${version#v}; shift 2 ;;
    --mirror) [ -n "${2:-}" ] || die "--mirror 后面要写代理前缀"; mirror=$2; shift 2 ;;
    --uninstall) uninstall=1; shift ;;
    --purge) purge=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "不认识的参数：$1" ;;
  esac
done

[ "$(id -u)" -eq 0 ] || die "要用 root 运行，命令里的 bash 前面加 sudo"
[ "$(uname -s)" = Linux ] || die "只支持 Linux"
command -v systemctl >/dev/null && [ -d /run/systemd/system ] || die "需要 systemd"

if [ "$uninstall" = 1 ]; then
  systemctl disable --now p2pcli-server >/dev/null 2>&1 || true
  rm -f "$UNIT" "$BIN"
  rmdir /opt/p2pcli 2>/dev/null || true
  systemctl daemon-reload
  if [ "$purge" = 1 ]; then
    rm -rf /var/lib/private/p2pcli-server /var/lib/p2pcli-server
    say "已卸载，设备库、中继证书/Token 和服务器私钥也删了"
  else
    say "已卸载。设备库、中继配置和服务器私钥还在 /var/lib/private/p2pcli-server，重装后配置与指纹不变；要一起删就加 --purge"
  fi
  exit 0
fi

case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *) die "不支持这种 CPU：$(uname -m)，只有 x86_64 和 aarch64 的版本" ;;
esac

if command -v curl >/dev/null; then
  fetch() { curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"; }
  peek() { curl -fsS4 --max-time 5 "$1"; }
elif command -v wget >/dev/null; then
  fetch() { wget -q -T 15 -t 3 -O "$2" "$1"; }
  peek() { wget -q -4 -T 5 -O - "$1"; }
else
  die "需要 curl 或 wget"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

if [ -z "$version" ]; then
  say "查最新版本"
  fetch "https://api.github.com/repos/$REPO/releases?per_page=30" "$tmp/releases.json" \
    || die "连不上 api.github.com 查版本，可以用 --version 指定，例如 --version 0.1.0"
  tag=$(grep -o '"tag_name": *"server-v[^"]*"' "$tmp/releases.json" | awk -F'"' 'NR==1 {print $4}' || true)
  [ -n "$tag" ] || die "发布页上还没有牵线服务器的版本"
else
  tag="server-v$version"
fi

base="${mirror}https://github.com/$REPO/releases/download/$tag"
say "下载 $tag（$arch）"
fetch "$base/p2pcli-server-linux-$arch" "$tmp/p2pcli-server" || die "下载失败：$base/p2pcli-server-linux-$arch"
fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" || die "下载校验和失败"
want=$(awk -v f="p2pcli-server-linux-$arch" '$2 == f {print $1}' "$tmp/SHA256SUMS")
got=$(sha256sum "$tmp/p2pcli-server" | awk '{print $1}')
[ -n "$want" ] && [ "$want" = "$got" ] || die "校验和对不上，下载的文件可能坏了或被改过"
chmod 755 "$tmp/p2pcli-server"
"$tmp/p2pcli-server" --version >/dev/null || die "下载的程序在这台机器上跑不起来"

old=""
[ -x "$BIN" ] && old=$("$BIN" --version 2>/dev/null | awk '{print $2}' || true)
install -d -m 755 /opt/p2pcli
# 先放到旁边再改名，正在跑的旧程序不受影响
install -m 755 "$tmp/p2pcli-server" "$BIN.new"
mv -f "$BIN.new" "$BIN"

# IP 归属地库（ip2region，Apache-2.0 / MIT）：设备地图按它查设备在哪个城市。放在程序旁边，服务器启动时自己找；
# 下不下来不影响别的功能，只是设备地图上没有位置。每次安装、升级都重新下一份，库会更新
# 只开中继的（这次指定的，或者升级时原来就是）用不上
geo_skip=$relay_only
[ "$reconfigure" != 1 ] && [ -f "$UNIT" ] && grep -q -- '--relay-only' "$UNIT" && geo_skip=1
if [ "$geo_skip" != 1 ]; then
  for f in ip2region_v4.xdb ip2region_v6.xdb; do
    if fetch "${mirror}https://github.com/lionsoul2014/ip2region/raw/master/data/$f" "$tmp/$f" \
      && [ "$(head -c 2 "$tmp/$f" | od -An -tu1 | tr -d ' ')" = "30" ]; then
      install -m 644 "$tmp/$f" "/opt/p2pcli/$f.new" && mv -f "/opt/p2pcli/$f.new" "/opt/p2pcli/$f"
      say "更新了 IP 归属地库 $f"
    else
      echo "没下载到 IP 归属地库 $f，设备地图上暂时没有位置（可以以后手动放到 /opt/p2pcli/）" >&2
    fi
  done
fi

need_priv_cap=0
effective_relay_https=""
effective_relay_http=""

if [ ! -f "$UNIT" ] || [ "$reconfigure" = 1 ]; then
  if [ -z "$public_ip" ]; then
    for u in https://4.ipw.cn https://api.ipify.org https://ifconfig.me/ip; do
      ip=$(peek "$u" 2>/dev/null | tr -d '[:space:]' || true)
      if [[ "$ip" =~ ^[0-9]+(\.[0-9]+){3}$ ]]; then public_ip=$ip; break; fi
    done
  fi
  args="--data-dir $DATA --port $port"
  [ -n "$ws_port" ] && args="$args --ws-port $ws_port"
  [ -n "$public_ip" ] && args="$args --public-ip $(systemd_quote "$public_ip")"

  if [ "$with_relay" = 1 ]; then
    if [ "$relay_only" = 1 ]; then
      args="$args --relay-only"
    else
      args="$args --with-relay"
    fi

    resolved_mode="$relay_mode"
    if [ "$resolved_mode" = "auto" ]; then
      if [ -n "$relay_domain" ]; then
        resolved_mode="domain"
      elif [ -n "$public_ip" ] && [[ "$public_ip" =~ ^[0-9]+(\.[0-9]+){3}$ ]] && port_free "${relay_https_port:-443}"; then
        resolved_mode="sslip"
        say "无域名模式：检测到公网 IP $public_ip 且 443 端口可用，自动使用 sslip.io + Let's Encrypt"
      else
        resolved_mode="self-signed"
        say "无域名回退模式：启用纯 IP 自签证书 + SHA-256 指纹钉选（HTTPS ${relay_https_port:-8443}）"
      fi
    fi

    case "$resolved_mode" in
      domain)
        [ -n "$relay_domain" ] || die "--relay-mode domain 需要提供 --relay-domain"
        effective_relay_https=${relay_https_port:-443}
        effective_relay_http=${relay_http_port:-$(port_free 80 && echo 80 || echo 0)}
        args="$args --relay-tls acme --relay-domain $(systemd_quote "$relay_domain")"
        ;;
      sslip)
        [ -n "$public_ip" ] || die "--relay-mode sslip 需要先能获取公网 IP，或通过 --public-ip 指定"
        dashed=${public_ip//./-}
        dashed=${dashed//:/-}
        relay_domain="${dashed}.sslip.io"
        effective_relay_https=${relay_https_port:-443}
        effective_relay_http=${relay_http_port:-$(port_free 80 && echo 80 || echo 0)}
        args="$args --relay-tls acme --relay-domain $(systemd_quote "$relay_domain")"
        ;;
      nip)
        [ -n "$public_ip" ] || die "--relay-mode nip 需要先能获取公网 IP，或通过 --public-ip 指定"
        relay_domain="${public_ip}.nip.io"
        effective_relay_https=${relay_https_port:-443}
        effective_relay_http=${relay_http_port:-$(port_free 80 && echo 80 || echo 0)}
        args="$args --relay-tls acme --relay-domain $(systemd_quote "$relay_domain")"
        ;;
      self-signed)
        effective_relay_https=${relay_https_port:-8443}
        effective_relay_http=${relay_http_port:-0}
        args="$args --relay-tls self-signed"
        ;;
    esac

    args="$args --relay-https-port $effective_relay_https --relay-http-port $effective_relay_http --relay-quic-port $relay_quic_port"
    [ -n "$relay_acme_email" ] && args="$args --relay-acme-email $(systemd_quote "$relay_acme_email")"
    [ -n "$relay_token" ] && args="$args --relay-token $(systemd_quote "$relay_token")"
    [ "$relay_no_auth" = 1 ] && args="$args --relay-no-auth"
    [ -n "$relay_name" ] && args="$args --relay-name $(systemd_quote "$relay_name")"
    args="$args --relay-max-conns $relay_max_conns"
    [ -n "$relay_max_screen_mbps" ] && args="$args --relay-max-screen-mbps $relay_max_screen_mbps"
    [ "$relay_no_screen" = 1 ] && args="$args --relay-no-screen"

    if [ "$effective_relay_https" -lt 1024 ] || { [ "$effective_relay_http" -gt 0 ] && [ "$effective_relay_http" -lt 1024 ]; }; then
      need_priv_cap=1
    fi
  fi

  cap_lines=""
  if [ "$need_priv_cap" = 1 ]; then
    cap_lines=$'AmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE'
  fi

  cat >"$UNIT" <<EOF
[Unit]
Description=P2PCLI rendezvous and relay server
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=$BIN $args
DynamicUser=yes
StateDirectory=p2pcli-server
Restart=always
RestartSec=3
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
LimitNOFILE=65536
$cap_lines

[Install]
WantedBy=multi-user.target
EOF
  say "写好服务配置 $UNIT"
else
  # 升级：端口以现有配置为准
  port=$(grep -o -- '--port [0-9]*' "$UNIT" | awk 'NR==1 {print $2}' || true)
  port=${port:-7788}
  ws_port=$(grep -o -- '--ws-port [0-9]*' "$UNIT" | awk 'NR==1 {print $2}' || true)
  if grep -qE -- '--(with-relay|relay-only)' "$UNIT"; then
    with_relay=1
    grep -q -- '--relay-only' "$UNIT" && relay_only=1 || true
    effective_relay_https=$(grep -o -- '--relay-https-port [0-9]*' "$UNIT" | awk 'NR==1 {print $2}' || true)
    effective_relay_http=$(grep -o -- '--relay-http-port [0-9]*' "$UNIT" | awk 'NR==1 {print $2}' || true)
    relay_quic_port=$(grep -o -- '--relay-quic-port [0-9]*' "$UNIT" | awk 'NR==1 {print $2}' || echo 7842)
  fi
fi

if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q "Status: active"; then
  if [ "$relay_only" != 1 ]; then
    ufw allow "$port/udp" >/dev/null && say "ufw 已放行 UDP $port"
  fi
  if [ "$with_relay" = 1 ]; then
    [ -n "$effective_relay_https" ] && ufw allow "$effective_relay_https/tcp" >/dev/null && say "ufw 已放行 TCP $effective_relay_https"
    [ -n "$effective_relay_http" ] && [ "$effective_relay_http" -gt 0 ] && ufw allow "$effective_relay_http/tcp" >/dev/null && say "ufw 已放行 TCP $effective_relay_http"
    [ "${relay_quic_port:-0}" -gt 0 ] && ufw allow "$relay_quic_port/udp" >/dev/null && say "ufw 已放行 UDP $relay_quic_port"
  fi
fi
if command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  if [ "$relay_only" != 1 ]; then
    firewall-cmd --permanent --add-port="$port/udp" >/dev/null && say "firewalld 已放行 UDP $port"
  fi
  if [ "$with_relay" = 1 ]; then
    [ -n "$effective_relay_https" ] && firewall-cmd --permanent --add-port="$effective_relay_https/tcp" >/dev/null && say "firewalld 已放行 TCP $effective_relay_https"
    [ -n "$effective_relay_http" ] && [ "$effective_relay_http" -gt 0 ] && firewall-cmd --permanent --add-port="$effective_relay_http/tcp" >/dev/null && say "firewalld 已放行 TCP $effective_relay_http"
    [ "${relay_quic_port:-0}" -gt 0 ] && firewall-cmd --permanent --add-port="$relay_quic_port/udp" >/dev/null && say "firewalld 已放行 UDP $relay_quic_port"
  fi
  firewall-cmd --reload >/dev/null || true
fi

systemctl daemon-reload
systemctl enable p2pcli-server >/dev/null 2>&1
since=$(date '+%Y-%m-%d %H:%M:%S')
systemctl restart p2pcli-server
addr=""
relay_link=""
for _ in $(seq 1 40); do
  logs=$(journalctl -u p2pcli-server --since "$since" -o cat 2>/dev/null || true)
  if [ "$relay_only" != 1 ] && [ -z "$addr" ]; then
    addr=$(printf '%s\n' "$logs" | grep -oE '^[0-9a-f]{64}@[^ ]+' | awk 'END {print}' || true)
  fi
  if [ "$with_relay" = 1 ] && [ -z "$relay_link" ]; then
    relay_link=$(printf '%s\n' "$logs" | sed -n 's/^RELAY_SHARE_LINK=//p' | awk 'END {print}' || true)
  fi
  ready=1
  [ "$relay_only" != 1 ] && [ -z "$addr" ] && ready=0
  [ "$with_relay" = 1 ] && [ -z "$relay_link" ] && ready=0
  [ "$ready" = 1 ] && break
  sleep 0.5
done
if ! systemctl is-active --quiet p2pcli-server || { [ "$relay_only" != 1 ] && [ -z "$addr" ]; } || { [ "$with_relay" = 1 ] && [ -z "$relay_link" ]; }; then
  journalctl -u p2pcli-server -n 30 --no-pager || true
  die "服务没起来或启动超时，上面是它的日志"
fi

new=$("$BIN" --version | awk '{print $2}')
echo
if [ -n "$old" ] && [ "$old" != "$new" ]; then
  echo "P2PCLI 服务器已从 $old 升级到 $new，正在运行。"
else
  echo "P2PCLI 服务器 $new 正在运行，开机自动启动，出错自动重启。"
fi

if [ "$relay_only" != 1 ]; then
  cat <<EOF

在 P2PCLI 的 设置 → 牵线服务器 里填：

  $addr

@ 后面的 IP 也可以换成直接解析到这台服务器的域名。
还要在云服务器控制台的安全组（或防火墙）里放行 UDP $port，不然外面连不进来。
EOF
fi

if [ "$with_relay" = 1 ]; then
  cat <<EOF

=== 嵌入式自建中继分享口令（复制整行到 P2PCLI 设置 → 中继节点池 导入，或任意处粘贴） ===

RELAY_SHARE_LINK=$relay_link

记得在云服务器安全组放行：
EOF
  [ -n "$effective_relay_https" ] && echo "  - TCP $effective_relay_https（中继 HTTPS / WSS）"
  [ -n "$effective_relay_http" ] && [ "$effective_relay_http" -gt 0 ] && echo "  - TCP $effective_relay_http（中继 HTTP / ACME 探测）"
  [ "${relay_quic_port:-0}" -gt 0 ] && echo "  - UDP $relay_quic_port（中继 QUIC 测速发现）"
fi

if [ -n "$ws_port" ]; then
  cat <<EOF

WebSocket 入口开在 $ws_port 端口，是明文的，别直接对外开放。
在本机用 nginx、Caddy 加 HTTPS 转发过来，或者放在 CDN 后面，软件里填 wss://你的域名。
EOF
fi
echo
echo "看日志与二维码：journalctl -u p2pcli-server -n 80 --no-pager"
echo "卸载：本命令加 --uninstall"
