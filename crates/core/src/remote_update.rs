//! 远端官方源引导更新器（仅限 `host` feature，供尚不支持 `trigger_apply` 的旧版从机平滑升版）。
//!
//! 安全底线：
//! - 严禁携带任意第三方 URL 或由主控端拼接的远程脚本下载地址
//! - 对端脚本仅从官方 GitHub Release 清单（`canary` 或 `latest` 的 `latest.json`）拉取清单，
//!   校验目标安装包 URL 前缀严格属于官方仓库 Release 路径，并强制核对 `SHA256SUMS` 校验和
//! - 严格同通道更新，目标版本号低于或等于对端当前版本时拒绝降级

use anyhow::{Result, bail};

use crate::client::{ExecEvent, RemoteHost};
use crate::version_sync::{SemVer, normalize_channel};

const OFFICIAL_RELEASE_PREFIX: &str = "https://github.com/ILoveBingLu/P2PCLI/releases/download/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteExecOutcome {
    Started {
        target_version: String,
        detail: String,
    },
    AlreadyUpToDate {
        detail: String,
    },
    ManualRequired {
        detail: String,
    },
}

/// 生成供旧版从机执行的「只认官方源＋校验 SHA256SUMS＋后台无损重启」远程更新指令。
pub fn build_remote_exec_updater_command(
    platform: &str,
    mode_hint: Option<&str>,
    target_channel: &str,
    target_version: &str,
    portable: bool,
) -> Result<String> {
    let ch = normalize_channel(target_channel)
        .ok_or_else(|| anyhow::anyhow!("发布通道无效：{target_channel}"))?;
    let ver = SemVer::parse(target_version)?.to_string();

    if portable {
        bail!("便携版不支持通过远程命令行直接覆盖整个文件夹，请手动下载新版 portable.zip");
    }
    let plat = platform.trim().to_ascii_lowercase();
    if matches!(plat.as_str(), "android" | "ios" | "harmonyos") {
        bail!("手机端不支持通过远程命令行自更新");
    }

    let manifest_tag = if ch == "canary" { "canary" } else { "latest" };
    let manifest_url = format!("{OFFICIAL_RELEASE_PREFIX}{manifest_tag}/latest.json");

    if plat == "windows" {
        let mode_str = mode_hint.unwrap_or("gui");
        let ps_script = build_windows_powershell_script(ch, &ver, &manifest_url, mode_str);
        return Ok(encode_powershell_command(&ps_script));
    }

    let mode_str = mode_hint.unwrap_or(if plat == "macos" { "gui" } else { "daemon" });
    Ok(build_unix_shell_command(ch, &ver, &manifest_url, mode_str))
}

/// 在已连接的远端主机上执行官方源引导更新并解析结构化结果。
pub async fn run_remote_exec_updater(
    remote: &RemoteHost,
    platform: &str,
    mode_hint: Option<&str>,
    target_channel: &str,
    target_version: &str,
    portable: bool,
) -> Result<RemoteExecOutcome> {
    let cmd = match build_remote_exec_updater_command(
        platform,
        mode_hint,
        target_channel,
        target_version,
        portable,
    ) {
        Ok(c) => c,
        Err(e) => {
            return Ok(RemoteExecOutcome::ManualRequired {
                detail: format!("{e:#}"),
            });
        }
    };

    let mut stream = remote.exec(&cmd, None, Some(240)).await?;
    let mut stdout_buf = String::new();
    let mut stderr_buf = String::new();
    let mut exit_code: Option<i32> = None;

    while let Ok(ev) = stream.next().await {
        match ev {
            ExecEvent::Stdout(b) => {
                if stdout_buf.len() < 16 * 1024 {
                    stdout_buf.push_str(&String::from_utf8_lossy(&b));
                }
            }
            ExecEvent::Stderr(b) => {
                if stderr_buf.len() < 16 * 1024 {
                    stderr_buf.push_str(&String::from_utf8_lossy(&b));
                }
            }
            ExecEvent::Exit {
                code,
                timed_out,
                ..
            } => {
                exit_code = code;
                if timed_out {
                    bail!("远端官方引导更新下载超时（超过 240 秒）");
                }
                break;
            }
        }
    }

    for line in stdout_buf.lines().rev() {
        let trimmed = line.trim();
        if let Some(ver) = trimmed.strip_prefix("P2PCLI_REMOTE_EXEC_STARTED:") {
            let v = ver.trim().to_string();
            return Ok(RemoteExecOutcome::Started {
                detail: format!("已通过 P2P 官方引导器下载并启动升级至 v{v}（旧版兼容路径）"),
                target_version: v,
            });
        }
        if let Some(ver) = trimmed.strip_prefix("P2PCLI_REMOTE_ALREADY_UP_TO_DATE:") {
            return Ok(RemoteExecOutcome::AlreadyUpToDate {
                detail: format!("对端已安装或等于最新官方版本 v{}", ver.trim()),
            });
        }
        if let Some(reason) = trimmed.strip_prefix("P2PCLI_REMOTE_MANUAL_REQUIRED:") {
            return Ok(RemoteExecOutcome::ManualRequired {
                detail: reason.trim().to_string(),
            });
        }
    }

    if exit_code != Some(0) {
        let combined = format!("{stderr_buf}\n{stdout_buf}");
        let last_err = combined
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("远端引导脚本执行失败");
        bail!("远端官方更新失败（exit={exit_code:?}）：{last_err}");
    }

    bail!("远端更新脚本未返回明确状态标记")
}

/// 生成基于 Base64 封装的 POSIX `/bin/sh` 引导指令：零单引号、零反斜杠转义，兼容 `zsh`/`bash`/`dash`/`fish`。
fn build_unix_shell_command(
    channel: &str,
    target_version: &str,
    default_manifest: &str,
    mode_hint: &str,
) -> String {
    use base64::Engine as _;

    let app_name = if channel == "canary" {
        "P2PCLI Canary.app"
    } else {
        "P2PCLI.app"
    };
    let launch_label = if channel == "canary" {
        "io.github.ilovebinglu.p2pcli.canary"
    } else {
        "io.github.ilovebinglu.p2pcli"
    };
    let tag_prefix = if channel == "canary" { "canary-v" } else { "v" };
    let header = format!(
        r#"#!/bin/sh
set -eu
WANT_CH='{channel}'
TARGET_VER='{target_version}'
MODE_HINT='{mode_hint}'
APP_NAME='{app_name}'
LAUNCH_LABEL='{launch_label}'
TAG_PREFIX='{tag_prefix}'
OFFICIAL_PREFIX='{OFFICIAL_RELEASE_PREFIX}'
MANIFEST_URL="${{P2PCLI_UPDATE_MANIFEST_URL:-{default_manifest}}}"
"#
    );
    let body = r####"case "$MANIFEST_URL" in
  "$OFFICIAL_PREFIX"*|http://127.0.0.1:*|http://[::1]:*|http://localhost:*) ;;
  *) echo "rejected untrusted manifest url: $MANIFEST_URL" >&2; exit 2 ;;
esac

OS="$(uname -s)"
ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
  arm64|aarch64) DARWIN_KEY="darwin-aarch64"; LINUX_KEY="linux-aarch64"; CLI_ARCH="aarch64" ;;
  x86_64|amd64) DARWIN_KEY="darwin-x86_64"; LINUX_KEY="linux-x86_64"; CLI_ARCH="x86_64" ;;
  *) echo "unsupported arch: $ARCH_RAW" >&2; exit 3 ;;
esac
MANIFEST_KEY="$DARWIN_KEY"
if [ "$OS" = "Linux" ]; then
  MANIFEST_KEY="$LINUX_KEY"
fi

# 顺着 ppid 链识别当前 exec 所属的真实祖先进程，避免误伤同机其他通道或测试实例。
ANC_GUI=""
ANC_CLI=""
ANC_CLI_PID=""
CUR_PID=$$
STEP=0
while [ "$STEP" -lt 16 ] && [ -n "$CUR_PID" ] && [ "$CUR_PID" -gt 1 ] 2>/dev/null; do
  INFO="$(ps -o ppid=,args= -p "$CUR_PID" 2>/dev/null || true)"
  [ -n "$INFO" ] || break
  PPID_VAL="$(printf '%s\n' "$INFO" | awk '{print $1}')"
  ARGS_VAL="$(printf '%s\n' "$INFO" | sed 's/^[[:space:]]*[0-9][0-9]*[[:space:]]*//')"
  case "$ARGS_VAL" in
    *"/$APP_NAME/Contents/MacOS/p2pcli-app"*)
      [ -z "$ANC_GUI" ] && ANC_GUI="$ARGS_VAL"
      ;;
    *"p2pcli "*"daemon run"*)
      if [ -z "$ANC_CLI" ]; then
        ANC_CLI="$ARGS_VAL"
        ANC_CLI_PID="$CUR_PID"
      fi
      ;;
  esac
  [ -n "$PPID_VAL" ] && [ "$PPID_VAL" != "$CUR_PID" ] || break
  CUR_PID="$PPID_VAL"
  STEP=$((STEP + 1))
done

TMP="$(mktemp -d /tmp/p2pcli-remupd.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
MANIFEST="$TMP/latest.json"
curl -fsSL --connect-timeout 15 --max-time 60 "$MANIFEST_URL" -o "$MANIFEST"

parse_manifest() {
  if [ "$OS" = "Darwin" ] && command -v osascript >/dev/null 2>&1; then
    osascript -l JavaScript -e 'ObjC.import("Foundation"); var s = $.NSString.stringWithContentsOfFileEncodingError("'"$MANIFEST"'", 4, null); if (!s || s.isNil()) { throw new Error("read manifest failed"); } var d = JSON.parse(ObjC.unwrap(s)); var p = d.platforms && d.platforms["'"$1"'"]; [d.version || "", (p && p.url) || ""].join("\t");'
  elif command -v node >/dev/null 2>&1; then
    node -e 'const d = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")); const p = d.platforms && d.platforms[process.argv[2]]; console.log((d.version || "") + "\t" + (p && p.url ? p.url : ""));' "$MANIFEST" "$1"
  elif command -v python3 >/dev/null 2>&1; then
    python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); p=d.get("platforms",{}).get(sys.argv[2],{}); print((d.get("version") or "") + "\t" + (p.get("url") or ""))' "$MANIFEST" "$1"
  else
    echo "missing json parser (osascript/node/python3)" >&2
    return 4
  fi
}

semver_cmp() {
  if [ "$OS" = "Darwin" ] && command -v osascript >/dev/null 2>&1; then
    osascript -l JavaScript -e 'function parse(v){var m=String(v).trim().split("+")[0].split("-");var c=m[0].split(".").map(Number);var p=m.length>1?m.slice(1).join("-").split("."):[];return {c:c,p:p};} function cmp(a,b){var pa=parse(a),pb=parse(b);for(var i=0;i<3;i++){if(pa.c[i]!==pb.c[i])return pa.c[i]<pb.c[i]?-1:1;} if(pa.p.length===0&&pb.p.length===0)return 0; if(pa.p.length===0)return 1; if(pb.p.length===0)return -1; var n=Math.min(pa.p.length,pb.p.length);for(var i=0;i<n;i++){var sa=pa.p[i],sb=pb.p[i];if(sa===sb)continue;var na=/^[0-9]+$/.test(sa)?Number(sa):null,nb=/^[0-9]+$/.test(sb)?Number(sb):null;if(na!==null&&nb!==null)return na<nb?-1:1;if(na!==null)return -1;if(nb!==null)return 1;return sa<sb?-1:1;} return pa.p.length===pb.p.length?0:(pa.p.length<pb.p.length?-1:1);} cmp("'"$1"'","'"$2"'");'
  elif command -v node >/dev/null 2>&1; then
    node -e 'function p(v){const[a,...b]=String(v).trim().split("+")[0].split("-");return{c:a.split(".").map(Number),p:b.length?b.join("-").split("."):[]};} const a=p(process.argv[1]),b=p(process.argv[2]);let r=0;for(let i=0;i<3&&!r;i++)if(a.c[i]!==b.c[i])r=a.c[i]<b.c[i]?-1:1;if(!r){if(!a.p.length&&!b.p.length)r=0;else if(!a.p.length)r=1;else if(!b.p.length)r=-1;else{for(let i=0;i<Math.min(a.p.length,b.p.length)&&!r;i++){const x=a.p[i],y=b.p[i];if(x!==y){const nx=/^[0-9]+$/.test(x),ny=/^[0-9]+$/.test(y);r=nx&&ny?(Number(x)<Number(y)?-1:1):nx?-1:ny?1:(x<y?-1:1);}}if(!r)r=a.p.length===b.p.length?0:(a.p.length<b.p.length?-1:1);}}console.log(r);' "$1" "$2"
  else
    [ "$1" = "$2" ] && echo 0 || echo 1
  fi
}

USE_GUI=0
if [ "$OS" = "Darwin" ]; then
  if [ -n "$ANC_GUI" ]; then
    USE_GUI=1
  elif [ -z "$ANC_CLI" ] && [ "$MODE_HINT" = "gui" ]; then
    USE_GUI=1
  fi
fi

if [ "$USE_GUI" -eq 1 ]; then
  PARSED="$(parse_manifest "$DARWIN_KEY")"
  REM_VER="$(printf '%s' "$PARSED" | cut -f1)"
  ASSET_URL="$(printf '%s' "$PARSED" | cut -f2)"
  [ -n "$REM_VER" ] && [ -n "$ASSET_URL" ] || { echo "missing platform entry $DARWIN_KEY in latest.json" >&2; exit 5; }
  if [ "$WANT_CH" = "canary" ]; then
    case "$REM_VER" in *-canary*) ;; *) echo "channel mismatch in manifest: $REM_VER" >&2; exit 6 ;; esac
  else
    case "$REM_VER" in *-canary*) echo "channel mismatch in manifest: $REM_VER" >&2; exit 6 ;; esac
  fi
  case "$ASSET_URL" in
    "$OFFICIAL_PREFIX"*|http://127.0.0.1:*|http://[::1]:*|http://localhost:*) ;;
    *) echo "rejected untrusted asset url: $ASSET_URL" >&2; exit 7 ;;
  esac

  APP_PATH=""
  RUNNING_LINE="$ANC_GUI"
  if [ -z "$RUNNING_LINE" ]; then
    RAW_LINE="$(ps -eo pid=,args= | grep -F "/$APP_NAME/Contents/MacOS/p2pcli-app" | grep -v grep | head -n 1 || true)"
    if [ -n "$RAW_LINE" ]; then
      RUNNING_LINE="$(printf '%s\n' "$RAW_LINE" | sed 's/^[[:space:]]*[0-9][0-9]*[[:space:]]*//')"
    fi
  fi
  if [ -n "$RUNNING_LINE" ]; then
    NO_SUFF="${RUNNING_LINE%%/Contents/MacOS/p2pcli-app*}"
    [ -x "$NO_SUFF/Contents/MacOS/p2pcli-app" ] && APP_PATH="$NO_SUFF"
  fi
  if [ -z "$APP_PATH" ] || [ ! -d "$APP_PATH" ]; then
    for CAND in "/Applications/$APP_NAME" "$HOME/Applications/$APP_NAME"; do
      if [ -d "$CAND" ]; then
        APP_PATH="$CAND"
        break
      fi
    done
  fi
  if [ -z "$APP_PATH" ] || [ ! -d "$APP_PATH" ]; then
    echo "P2PCLI_REMOTE_MANUAL_REQUIRED:未在目标 Mac 上找到 $APP_NAME 安装目录，请手动覆盖安装"
    exit 0
  fi
  APP_PARENT="$(dirname "$APP_PATH")"
  if [ ! -w "$APP_PATH" ] || [ ! -w "$APP_PARENT" ]; then
    echo "P2PCLI_REMOTE_MANUAL_REQUIRED:当前用户对 $APP_PATH 无写权限"
    exit 0
  fi
  PLIST_INFO="$APP_PATH/Contents/Info.plist"
  CUR_VER="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$PLIST_INFO" 2>/dev/null || true)"
  if [ -n "$CUR_VER" ]; then
    CMP_RES="$(semver_cmp "$REM_VER" "$CUR_VER" 2>/dev/null || echo 1)"
    if [ "$CMP_RES" = "0" ] || [ "$CMP_RES" = "-1" ]; then
      echo "P2PCLI_REMOTE_ALREADY_UP_TO_DATE:$CUR_VER"
      exit 0
    fi
  fi

  ASSET_BASE="${ASSET_URL%/*}"
  ASSET_FILE="${ASSET_URL##*/}"
  SUMS_FILE="$TMP/SHA256SUMS"
  ARCHIVE="$TMP/$ASSET_FILE"
  curl -fsSL --connect-timeout 15 --max-time 60 "$ASSET_BASE/SHA256SUMS" -o "$SUMS_FILE"
  curl -fsSL --connect-timeout 15 --max-time 420 "$ASSET_URL" -o "$ARCHIVE"
  EXPECTED_SHA="$(awk -v f="$ASSET_FILE" '$2==f || $2==("*" f) {print $1; exit}' "$SUMS_FILE")"
  [ -n "$EXPECTED_SHA" ] || { echo "missing $ASSET_FILE in SHA256SUMS" >&2; exit 8; }
  ACTUAL_SHA="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
  if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
    echo "sha256 mismatch for $ASSET_FILE" >&2
    exit 9
  fi

  STAGE="$TMP/stage"
  mkdir -p "$STAGE"
  tar -xzf "$ARCHIVE" -C "$STAGE"
  NEW_APP="$(find "$STAGE" -maxdepth 2 -name '*.app' -type d | head -n 1)"
  [ -n "$NEW_APP" ] && [ -x "$NEW_APP/Contents/MacOS/p2pcli-app" ] || { echo "invalid macOS app archive" >&2; exit 10; }

  PERSIST_DIR="$(mktemp -d /tmp/p2pcli-swap.XXXXXX)"
  mv "$NEW_APP" "$PERSIST_DIR/$APP_NAME"
  WAS_AUTOSTART=0
  case "$RUNNING_LINE" in *--autostart*) WAS_AUTOSTART=1 ;; esac
  UID_NUM="$(id -u)"
  REMUPD_LABEL="io.github.ilovebinglu.p2pcli.remupd.$$"
  FINISHER="$PERSIST_DIR/finish.sh"
  cat >"$FINISHER" <<EOF
#!/bin/sh
set -u
APP_PATH='$APP_PATH'
NEW_APP='$PERSIST_DIR/$APP_NAME'
BACKUP="$APP_PATH.bak.$$"
LABEL='$LAUNCH_LABEL'
REMUPD_LABEL='$REMUPD_LABEL'
UID_NUM='$UID_NUM'
PLIST="$HOME/Library/LaunchAgents/$LAUNCH_LABEL.plist"
WAS_AUTO='$WAS_AUTOSTART'
HAS_OWN_PLIST=0
HAS_ABANDON_PG=0
if [ -f "\$PLIST" ] && grep -Fq "\$APP_PATH" "\$PLIST" 2>/dev/null; then
  HAS_OWN_PLIST=1
  if grep -Fq "AbandonProcessGroup" "\$PLIST" 2>/dev/null; then
    HAS_ABANDON_PG=1
  fi
fi
sleep 1
if [ "\$HAS_OWN_PLIST" = "1" ] && [ "\$HAS_ABANDON_PG" = "1" ]; then
  launchctl bootout "gui/\$UID_NUM/\$LABEL" >/dev/null 2>&1 || true
fi
PIDS="\$(pgrep -f "\$APP_PATH/Contents/MacOS/p2pcli-app" || true)"
if [ -n "\$PIDS" ]; then
  for p in \$PIDS; do kill -TERM "\$p" >/dev/null 2>&1 || true; done
  i=0
  while [ "\$i" -lt 50 ]; do
    ALIVE=""
    for p in \$PIDS; do
      if kill -0 "\$p" >/dev/null 2>&1; then ALIVE="1"; fi
    done
    [ -z "\$ALIVE" ] && break
    sleep 0.1
    i=\$((i+1))
  done
  for p in \$PIDS; do kill -KILL "\$p" >/dev/null 2>&1 || true; done
fi
rm -rf "\$BACKUP"
if mv "\$APP_PATH" "\$BACKUP"; then
  if mv "\$NEW_APP" "\$APP_PATH"; then
    rm -rf "\$BACKUP"
  else
    mv "\$BACKUP" "\$APP_PATH" >/dev/null 2>&1 || true
    rm -rf '$PERSIST_DIR'
    exit 1
  fi
else
  rm -rf '$PERSIST_DIR'
  exit 1
fi
xattr -dr com.apple.quarantine "\$APP_PATH" >/dev/null 2>&1 || true
if [ "\$HAS_OWN_PLIST" = "1" ] && [ "\$HAS_ABANDON_PG" = "1" ]; then
  launchctl enable "gui/\$UID_NUM/\$LABEL" >/dev/null 2>&1 || true
  launchctl bootstrap "gui/\$UID_NUM" "\$PLIST" >/dev/null 2>&1 || true
  launchctl kickstart -k "gui/\$UID_NUM/\$LABEL" >/dev/null 2>&1 || open -g -a "\$APP_PATH"
elif [ "\$WAS_AUTO" = "1" ]; then
  open -g -a "\$APP_PATH" --args --autostart
else
  open -g -a "\$APP_PATH"
fi
rm -rf '$PERSIST_DIR'
(sleep 0.2; launchctl bootout "gui/\$UID_NUM/\$REMUPD_LABEL" >/dev/null 2>&1 || true) >/dev/null 2>&1 </dev/null &
EOF
  chmod +x "$FINISHER"
  # 临时 LaunchAgent + AbandonProcessGroup：防止旧版 canary.27 plist 缺少 AbandonProcessGroup 在 bootout 时误杀换包收尾进程。
  REMUPD_PLIST="$PERSIST_DIR/remupd.plist"
  cat >"$REMUPD_PLIST" <<PLISTEOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>$REMUPD_LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/sh</string>
    <string>$FINISHER</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>AbandonProcessGroup</key>
  <true/>
  <key>StandardOutPath</key>
  <string>/tmp/p2pcli-remote-update.log</string>
  <key>StandardErrorPath</key>
  <string>/tmp/p2pcli-remote-update.log</string>
</dict>
</plist>
PLISTEOF
  if launchctl bootstrap "gui/$UID_NUM" "$REMUPD_PLIST" >/dev/null 2>&1; then
    :
  else
    nohup /bin/sh "$FINISHER" >/tmp/p2pcli-remote-update.log 2>&1 </dev/null &
  fi
  echo "P2PCLI_REMOTE_EXEC_STARTED:$REM_VER"
  exit 0
fi

# 独立 CLI 或守护进程（Unix）
CLI_ARGS="$ANC_CLI"
CLI_PID="$ANC_CLI_PID"
if [ -z "$CLI_ARGS" ]; then
  RAW_CLI="$(ps -eo pid=,args= | grep -E 'p2pcli( |$).*(daemon run)' | grep -v grep | head -n 1 || true)"
  if [ -n "$RAW_CLI" ]; then
    CLI_PID="$(printf '%s\n' "$RAW_CLI" | awk '{print $1}')"
    CLI_ARGS="$(printf '%s\n' "$RAW_CLI" | sed 's/^[[:space:]]*[0-9][0-9]*[[:space:]]*//')"
  fi
fi
CLI_BIN=""
DATA_DIR_ARG=""
AFTER_RUN=""
if [ -n "$CLI_ARGS" ]; then
  NO_ARGS="${CLI_ARGS%% daemon run*}"
  CLI_BIN="$(printf '%s\n' "$NO_ARGS" | sed 's/ --data-dir .*//')"
  DATA_DIR_ARG="$(printf '%s\n' "$CLI_ARGS" | sed -n 's/.*--data-dir \([^ ]*\).*/\1/p')"
  AFTER_RUN="${CLI_ARGS#* daemon run}"
fi
if [ -z "$CLI_BIN" ] || [ ! -x "$CLI_BIN" ]; then
  CLI_BIN="$(command -v p2pcli 2>/dev/null || true)"
fi
if [ -z "$CLI_BIN" ] || [ ! -x "$CLI_BIN" ]; then
  echo "P2PCLI_REMOTE_MANUAL_REQUIRED:未找到可直接替换的 p2pcli 可执行文件"
  exit 0
fi

PARSED="$(parse_manifest "$MANIFEST_KEY" 2>/dev/null || true)"
REM_VER="$(printf '%s' "$PARSED" | cut -f1)"
[ -n "$REM_VER" ] || REM_VER="$TARGET_VER"
if [ "$WANT_CH" = "canary" ]; then
  case "$REM_VER" in *-canary*) ;; *) echo "channel mismatch in manifest: $REM_VER" >&2; exit 6 ;; esac
else
  case "$REM_VER" in *-canary*) echo "channel mismatch in manifest: $REM_VER" >&2; exit 6 ;; esac
fi

CUR_CLI_RAW="$("$CLI_BIN" --version 2>/dev/null | head -n 1 || true)"
CUR_CLI_VER="$(printf '%s\n' "$CUR_CLI_RAW" | sed 's/^p2pcli[[:space:]]*//; s/^canary-v//; s/^v//' | tr -d '[:space:]')"
if [ -n "$CUR_CLI_VER" ]; then
  CMP_RES="$(semver_cmp "$REM_VER" "$CUR_CLI_VER" 2>/dev/null || echo 1)"
  if [ "$CMP_RES" = "0" ] || [ "$CMP_RES" = "-1" ]; then
    echo "P2PCLI_REMOTE_ALREADY_UP_TO_DATE:$CUR_CLI_VER"
    exit 0
  fi
fi

TRIPLE="${CLI_ARCH}-apple-darwin"
if [ "$OS" = "Linux" ]; then
  TRIPLE="${CLI_ARCH}-unknown-linux-gnu"
fi
BASE_URL="${P2PCLI_UPDATE_BASE_URL:-$OFFICIAL_PREFIX${TAG_PREFIX}$REM_VER}"
case "$BASE_URL" in
  "$OFFICIAL_PREFIX"*|http://127.0.0.1:*|http://[::1]:*|http://localhost:*) ;;
  *) echo "rejected untrusted asset base url: $BASE_URL" >&2; exit 7 ;;
esac
ARCHIVE_NAME="p2pcli-cli_${REM_VER}_${TRIPLE}.tar.gz"
SUMS_FILE="$TMP/SHA256SUMS"
ARCHIVE="$TMP/$ARCHIVE_NAME"
curl -fsSL --connect-timeout 15 --max-time 60 "$BASE_URL/SHA256SUMS" -o "$SUMS_FILE"
curl -fsSL --connect-timeout 15 --max-time 300 "$BASE_URL/$ARCHIVE_NAME" -o "$ARCHIVE"
EXPECTED_SHA="$(awk -v f="$ARCHIVE_NAME" '$2==f || $2==("*" f) {print $1; exit}' "$SUMS_FILE")"
[ -n "$EXPECTED_SHA" ] || { echo "missing $ARCHIVE_NAME in SHA256SUMS" >&2; exit 8; }
if command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
else
  ACTUAL_SHA="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
fi
[ "$ACTUAL_SHA" = "$EXPECTED_SHA" ] || { echo "sha256 mismatch for $ARCHIVE_NAME" >&2; exit 9; }
mkdir -p "$TMP/cliunpack"
tar -xzf "$ARCHIVE" -C "$TMP/cliunpack"
NEW_CLI="$(find "$TMP/cliunpack" -name 'p2pcli' -type f | head -n 1)"
[ -n "$NEW_CLI" ] || { echo "missing p2pcli inside archive" >&2; exit 10; }
chmod 755 "$NEW_CLI"
if ! mv -f "$NEW_CLI" "$CLI_BIN"; then
  cp -f "$NEW_CLI" "$CLI_BIN.new.$$"
  mv -f "$CLI_BIN.new.$$" "$CLI_BIN"
fi
if [ -n "$CLI_ARGS" ]; then
  DD_FLAG=""
  if [ -n "$DATA_DIR_ARG" ]; then
    DD_FLAG="--data-dir '$DATA_DIR_ARG'"
  fi
  PERSIST_CLI="$(mktemp -d /tmp/p2pcli-clirestart.XXXXXX)"
  CLI_FIN="$PERSIST_CLI/restart.sh"
  cat >"$CLI_FIN" <<EOF
#!/bin/sh
set -u
OLD_PID='$CLI_PID'
sleep 1
'$CLI_BIN' $DD_FLAG daemon stop >/dev/null 2>&1 || true
i=0
while [ "\$i" -lt 50 ] && [ -n "\$OLD_PID" ] && kill -0 "\$OLD_PID" 2>/dev/null; do
  sleep 0.1
  i=\$((i+1))
done
'$CLI_BIN' $DD_FLAG daemon start $AFTER_RUN >/dev/null 2>&1 || true
rm -rf '$PERSIST_CLI'
EOF
  chmod +x "$CLI_FIN"
  nohup /bin/sh "$CLI_FIN" >/tmp/p2pcli-daemon-restart.log 2>&1 </dev/null &
fi
echo "P2PCLI_REMOTE_EXEC_STARTED:$REM_VER"
"####;
    let script = format!("{header}{body}");
    let b64 = base64::engine::general_purpose::STANDARD.encode(script.as_bytes());
    format!(
        "/bin/sh -c 'f=$(mktemp /tmp/p2pcli-up.XXXXXX) && printf %s {b64} | (base64 -d 2>/dev/null || base64 -D) > \"$f\" && /bin/sh \"$f\"; s=$?; rm -f \"$f\"; exit $s'"
    )
}

fn build_windows_powershell_script(
    channel: &str,
    target_version: &str,
    default_manifest: &str,
    mode_hint: &str,
) -> String {
    let want_is_canary = if channel == "canary" { "$true" } else { "$false" };
    let bundle_id = if channel == "canary" {
        "io.github.ilovebinglu.p2pcli.canary"
    } else {
        "io.github.ilovebinglu.p2pcli"
    };
    format!(
        r#"$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
if ([System.Diagnostics.Process]::GetCurrentProcess().SessionId -eq 0) {{
  Write-Output ("P2PCLI_REMOTE_MANUAL_REQUIRED:当前处于 Windows Session 0 系统服务待命模式，请登录桌面后由桌面版自动更新")
  exit 0
}}

$wantCanary = {want_is_canary}
$targetVer = '{target_version}'
$modeHint = '{mode_hint}'
$bundleId = '{bundle_id}'
$officialPrefix = '{OFFICIAL_RELEASE_PREFIX}'
$manifestUrl = if ($env:P2PCLI_UPDATE_MANIFEST_URL) {{ $env:P2PCLI_UPDATE_MANIFEST_URL }} else {{ '{default_manifest}' }}
if (-not ($manifestUrl.StartsWith($officialPrefix) -or $manifestUrl.StartsWith('http://127.0.0.1:') -or $manifestUrl.StartsWith('http://localhost:'))) {{
  throw "Rejected untrusted manifest URL: $manifestUrl"
}}

function Compare-SemVer([string]$a, [string]$b) {{
  function Parse-SV([string]$v) {{
    $clean = ($v.Trim().TrimStart('v') -split '\+')[0]
    $parts = $clean -split '-', 2
    $core = @($parts[0].Split('.') | ForEach-Object {{ [int]$_ }})
    while ($core.Count -lt 3) {{ $core += 0 }}
    $pre = if ($parts.Length -gt 1 -and $parts[1]) {{ @($parts[1].Split('.')) }} else {{ @() }}
    return @{{ Core = $core; Pre = $pre }}
  }}
  $pa = Parse-SV $a
  $pb = Parse-SV $b
  for ($i = 0; $i -lt 3; $i++) {{
    if ($pa.Core[$i] -ne $pb.Core[$i]) {{ return $pa.Core[$i].CompareTo($pb.Core[$i]) }}
  }}
  if ($pa.Pre.Count -eq 0 -and $pb.Pre.Count -eq 0) {{ return 0 }}
  if ($pa.Pre.Count -eq 0) {{ return 1 }}
  if ($pb.Pre.Count -eq 0) {{ return -1 }}
  $n = [Math]::Min($pa.Pre.Count, $pb.Pre.Count)
  for ($i = 0; $i -lt $n; $i++) {{
    $x = $pa.Pre[$i]
    $y = $pb.Pre[$i]
    if ($x -eq $y) {{ continue }}
    $nx = 0
    $ny = 0
    $ix = [int]::TryParse($x, [ref]$nx)
    $iy = [int]::TryParse($y, [ref]$ny)
    if ($ix -and $iy) {{ return $nx.CompareTo($ny) }}
    if ($ix) {{ return -1 }}
    if ($iy) {{ return 1 }}
    return [string]::CompareOrdinal($x, $y)
  }}
  return $pa.Pre.Count.CompareTo($pb.Pre.Count)
}}

$archKey = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()) {{
  'arm64' {{ 'windows-aarch64' }}
  'x86' {{ 'windows-i686' }}
  default {{ 'windows-x86_64' }}
}}

$tmp = Join-Path $env:TEMP ("p2pcli-remupd-" + [Guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {{
  $manifest = Invoke-RestMethod -Uri $manifestUrl -TimeoutSec 30
  $remVer = [string]$manifest.version
  if (-not $remVer) {{ throw 'Missing version in latest.json' }}
  $isCanaryVer = $remVer.ToLowerInvariant().Contains('-canary')
  if ($isCanaryVer -ne $wantCanary) {{ throw "Channel mismatch in manifest: $remVer" }}

  $procName = if ($wantCanary) {{ 'P2PCLI Canary' }} else {{ 'P2PCLI' }}
  $uninstKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$procName"
  $curVer = $null
  $instLoc = $null
  try {{
    $regObj = Get-ItemProperty -Path $uninstKey -ErrorAction SilentlyContinue
    if ($regObj) {{
      if ($regObj.DisplayVersion) {{ $curVer = [string]$regObj.DisplayVersion }}
      if ($regObj.InstallLocation) {{ $instLoc = ([string]$regObj.InstallLocation).Trim().Trim('"').TrimEnd('\') }}
    }}
  }} catch {{}}

  $guiCim = Get-CimInstance Win32_Process -Filter "Name='p2pcli-app.exe'" -ErrorAction SilentlyContinue | Where-Object {{
    if (-not $_.ExecutablePath) {{ return $false }}
    if ($instLoc) {{ return $_.ExecutablePath.StartsWith($instLoc + '\', [System.StringComparison]::OrdinalIgnoreCase) }}
    if ($wantCanary) {{ return ($_.ExecutablePath -match 'P2PCLI Canary') }}
    return ($_.ExecutablePath -notmatch 'Canary')
  }} | Select-Object -First 1

  if ($modeHint -eq 'gui' -or $null -ne $guiCim) {{
    $platObj = $manifest.platforms.$archKey
    if (-not $platObj -or -not $platObj.url) {{ throw "Missing platform $archKey in latest.json" }}
    $assetUrl = [string]$platObj.url
    if (-not ($assetUrl.StartsWith($officialPrefix) -or $assetUrl.StartsWith('http://127.0.0.1:') -or $assetUrl.StartsWith('http://localhost:'))) {{
      throw "Rejected untrusted installer URL: $assetUrl"
    }}
    if (-not $curVer -and $guiCim -and $guiCim.ExecutablePath) {{
      try {{ $curVer = [string](Get-Item -Path $guiCim.ExecutablePath -ErrorAction Stop).VersionInfo.ProductVersion }} catch {{}}
    }}
    if ($curVer) {{
      try {{
        if ((Compare-SemVer $remVer $curVer) -le 0) {{
          Write-Output ("P2PCLI_REMOTE_ALREADY_UP_TO_DATE:" + $curVer)
          exit 0
        }}
      }} catch {{}}
    }}
    $assetFile = [System.IO.Path]::GetFileName(([Uri]$assetUrl).AbsolutePath)
    $assetBase = $assetUrl.Substring(0, $assetUrl.LastIndexOf('/'))
    $sumsPath = Join-Path $tmp 'SHA256SUMS'
    $instPath = Join-Path $tmp $assetFile
    Invoke-WebRequest -Uri ($assetBase + '/SHA256SUMS') -OutFile $sumsPath -TimeoutSec 60 -UseBasicParsing
    Invoke-WebRequest -Uri $assetUrl -OutFile $instPath -TimeoutSec 420 -UseBasicParsing
    $expected = $null
    foreach ($line in (Get-Content $sumsPath)) {{
      $parts = ($line.Trim() -split '\s+', 2)
      if ($parts.Length -eq 2 -and $parts[1].Trim().TrimStart('*') -eq $assetFile) {{
        $expected = $parts[0].Trim().ToLowerInvariant()
        break
      }}
    }}
    if (-not $expected) {{ throw "Missing $assetFile in SHA256SUMS" }}
    $actual = (Get-FileHash -Path $instPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {{ throw "SHA256 mismatch for $assetFile" }}

    $guiPid = if ($guiCim) {{ [int]$guiCim.ProcessId }} else {{ 0 }}
    $guiExePath = if ($guiCim -and $guiCim.ExecutablePath) {{ [string]$guiCim.ExecutablePath }} elseif ($instLoc) {{ Join-Path $instLoc 'p2pcli-app.exe' }} else {{ '' }}
    $wasAutostart = if ($guiCim -and $guiCim.CommandLine -and $guiCim.CommandLine -match '--autostart') {{ 1 }} else {{ 0 }}
    $runnerPath = Join-Path $tmp 'run-update.ps1'
    $runnerScript = @'
param(
  [string]$InstPath,
  [string]$WorkDir,
  [string]$BundleId,
  [int]$GuiPid,
  [int]$WasAutostart,
  [string]$GuiExePath
)
$logPath = Join-Path $env:TEMP 'p2pcli-remote-update.log'
try {{
  Start-Sleep -Seconds 2
  $ev = $null
  $rights = [System.Security.AccessControl.EventWaitHandleRights]::Modify
  if ([System.Threading.EventWaitHandle]::TryOpenExisting("Local\P2PCLI-UpdateExit-$BundleId", $rights, [ref]$ev)) {{
    try {{ $ev.Set() | Out-Null }} finally {{ $ev.Dispose() }}
    if ($GuiPid -gt 0) {{
      for ($i = 0; $i -lt 24; $i++) {{
        if (-not (Get-Process -Id $GuiPid -ErrorAction SilentlyContinue)) {{ break }}
        Start-Sleep -Milliseconds 250
      }}
    }} else {{
      Start-Sleep -Seconds 2
    }}
  }}
  if ($GuiPid -gt 0 -and (Get-Process -Id $GuiPid -ErrorAction SilentlyContinue)) {{
    Stop-Process -Id $GuiPid -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 20; $i++) {{
      if (-not (Get-Process -Id $GuiPid -ErrorAction SilentlyContinue)) {{ break }}
      Start-Sleep -Milliseconds 250
    }}
  }}
  $nsisArgs = @('/S', '/UPDATE', '/R')
  if ($WasAutostart -eq 1) {{
    $nsisArgs += '/ARGS'
    $nsisArgs += '--autostart'
  }}
  $p = Start-Process -FilePath $InstPath -ArgumentList $nsisArgs -Wait -PassThru
  Add-Content -Path $logPath -Value ("[" + (Get-Date -Format o) + "] remote-update exit=" + $p.ExitCode + " installer=" + $InstPath) -Encoding UTF8
  if ($p.ExitCode -ne 0 -and $GuiExePath -and (Test-Path $GuiExePath)) {{
    $stillRunning = Get-CimInstance Win32_Process -Filter "Name='p2pcli-app.exe'" -ErrorAction SilentlyContinue | Where-Object {{
      $_.ExecutablePath -and $_.ExecutablePath.Equals($GuiExePath, [System.StringComparison]::OrdinalIgnoreCase)
    }}
    if (-not $stillRunning) {{
      $relaunchArgs = if ($WasAutostart -eq 1) {{ @('--autostart') }} else {{ @() }}
      if ($relaunchArgs.Count -gt 0) {{
        Start-Process -FilePath $GuiExePath -ArgumentList $relaunchArgs
      }} else {{
        Start-Process -FilePath $GuiExePath
      }}
      Add-Content -Path $logPath -Value ("[" + (Get-Date -Format o) + "] remote-update relaunched previous app after non-zero exit") -Encoding UTF8
    }}
  }}
}} catch {{
  Add-Content -Path $logPath -Value ("[" + (Get-Date -Format o) + "] remote-update error=" + $_.Exception.Message) -Encoding UTF8
}} finally {{
  if ($WorkDir -and (Test-Path $WorkDir)) {{
    Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue
  }}
}}
'@
    Set-Content -Path $runnerPath -Value $runnerScript -Encoding UTF8
    $psArgs = @(
      '-NoProfile',
      '-NonInteractive',
      '-ExecutionPolicy', 'Bypass',
      '-WindowStyle', 'Hidden',
      '-File', "`"$runnerPath`"",
      "`"$instPath`"",
      "`"$tmp`"",
      $bundleId,
      [string]$guiPid,
      [string]$wasAutostart,
      "`"$guiExePath`""
    )
    Start-Process -FilePath 'powershell.exe' -ArgumentList $psArgs -WindowStyle Hidden
    $tmp = $null
    Write-Output ("P2PCLI_REMOTE_EXEC_STARTED:" + $remVer)
    exit 0
  }}

  Write-Output ("P2PCLI_REMOTE_MANUAL_REQUIRED:Windows 独立 CLI 请在目标机器运行 p2pcli update apply")
}} finally {{
  if ($tmp -and (Test-Path $tmp)) {{ Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }}
}}
"#
    )
}

fn encode_powershell_command(script: &str) -> String {
    use base64::Engine as _;
    let mut utf16 = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    format!(
        "powershell.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {encoded}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_unix_and_windows_official_only_commands() {
        use base64::Engine as _;

        let mac_cmd = build_remote_exec_updater_command(
            "macos",
            Some("gui"),
            "canary",
            "0.1.41-canary.28.hanshou101",
            false,
        )
        .unwrap();
        assert!(
            !mac_cmd.contains('\\'),
            "unix command must not rely on backslashes that fish escapes"
        );
        assert!(mac_cmd.starts_with("/bin/sh -c '"));
        let b64 = mac_cmd
            .split("printf %s ")
            .nth(1)
            .and_then(|rest| rest.split(" | ").next())
            .expect("base64 payload in unix wrapper");
        let decoded = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .expect("valid base64"),
        )
        .expect("utf8 script");
        assert!(
            decoded.contains(
                "https://github.com/ILoveBingLu/P2PCLI/releases/download/canary/latest.json"
            )
        );
        assert!(decoded.contains("SHA256SUMS"));
        assert!(decoded.contains("P2PCLI Canary.app"));
        assert!(decoded.contains("AbandonProcessGroup"));
        assert!(decoded.contains("HAS_ABANDON_PG"));
        assert!(decoded.contains("pgrep -f \"\\$APP_PATH/Contents/MacOS/p2pcli-app\""));
        assert!(!decoded.contains("pgrep -f \"\\$APP_PATH/Contents/MacOS/\""));

        let win_cmd = build_remote_exec_updater_command(
            "windows",
            Some("gui"),
            "stable",
            "0.1.42",
            false,
        )
        .unwrap();
        assert!(win_cmd.contains("-EncodedCommand "));
        let decode_ps = |cmd: &str| -> String {
            let b64 = cmd
                .split("-EncodedCommand ")
                .nth(1)
                .expect("base64 payload in powershell wrapper");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .expect("valid base64");
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&units).expect("utf16le powershell script")
        };
        let win_stable = decode_ps(&win_cmd);
        assert!(win_stable.contains("SessionId -eq 0"));
        assert!(win_stable.contains("P2PCLI-UpdateExit-"));
        assert!(win_stable.contains("io.github.ilovebinglu.p2pcli"));
        assert!(!win_stable.contains("io.github.ilovebinglu.p2pcli.canary"));
        assert!(win_stable.contains("'/S', '/UPDATE', '/R'"));
        assert!(win_stable.contains("p2pcli-app.exe"));
        assert!(win_stable.contains("SHA256SUMS"));
        assert!(win_stable.contains("Compare-SemVer"));
        assert!(win_stable.contains("remote-update relaunched previous app after non-zero exit"));
        assert!(
            win_stable.find("TryOpenExisting").unwrap()
                < win_stable.find("Stop-Process -Id $GuiPid").unwrap()
        );

        let win_canary_cmd = build_remote_exec_updater_command(
            "windows",
            Some("gui"),
            "canary",
            "0.1.41-canary.31.hanshou101",
            false,
        )
        .unwrap();
        let win_canary = decode_ps(&win_canary_cmd);
        assert!(win_canary.contains("io.github.ilovebinglu.p2pcli.canary"));
        assert!(win_canary.contains("SessionId -eq 0"));
        assert!(win_canary.contains("P2PCLI-UpdateExit-"));
        assert!(win_canary.contains("'/S', '/UPDATE', '/R'"));

        assert!(
            build_remote_exec_updater_command("macos", Some("gui"), "canary", "0.1.41-canary.28.hanshou101", true)
                .is_err()
        );
        assert!(
            build_remote_exec_updater_command("android", None, "canary", "0.1.41-canary.28.hanshou101", false)
                .is_err()
        );
    }

    #[test]
    #[ignore = "used by scripts/e2e-mac-fleet.sh to emit the live generated Unix updater script"]
    fn dump_unix_remote_exec_command_for_e2e() {
        let ver = std::env::var("P2PCLI_E2E_TARGET_VERSION")
            .unwrap_or_else(|_| "0.1.41-canary.99.e2e".to_string());
        let cmd_daemon =
            build_remote_exec_updater_command("macos", Some("daemon"), "canary", &ver, false)
                .unwrap();
        let cmd_gui =
            build_remote_exec_updater_command("macos", Some("gui"), "canary", &ver, false).unwrap();
        println!("E2E_CMD_DAEMON={cmd_daemon}");
        println!("E2E_CMD_GUI={cmd_gui}");
    }
}
