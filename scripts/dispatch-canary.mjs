#!/usr/bin/env node
/**
 * 智能负载感知 Canary 发版调度器（Mac1 / Mac2 自托管 Runner + GitHub 云端自动兜底）：
 * - 实时探查 macmini1 与 macmini2 的 CPU 负载比、内存压力、磁盘余量、活跃编译进程与 Runner 在线/空闲态；
 * - 两台均空闲且 Runner 在线 → 挑更轻的一台；仅一台空闲 → 用空闲那台；均重负载或尚未注册 → 自动回落 GitHub 云端 macos-latest；
 * - 默认构建矩阵为 fleet（Mac Apple 芯片 + Windows x64 + Linux x64），并支持 --targets 自由指定单端或子集。
 */
import { execFileSync, spawnSync } from "node:child_process";
import os from "node:os";
import { pathToFileURL } from "node:url";

export const DEFAULT_LOAD_THRESHOLDS = {
  maxLoad1Ratio: 0.65,
  maxLoad5Ratio: 0.70,
  minAvailDiskGb: 20,
  maxActiveBuilds: 0,
  maxMemPressure: 1, // macOS kern.memorystatus_vm_pressure_level: 1=Normal, 2=Warn, 4=Critical
};

export const DEFAULT_MAC_NODES = [
  {
    id: "macmini1",
    hostMatch: ["yanchongwen"],
    p2pTarget: "5b12858859d1",
    sshTarget: "yanchongwen@192.168.3.20",
    sshProxy: "nc -b en1 %h %p",
  },
  {
    id: "macmini2",
    hostMatch: ["xlx"],
    p2pTarget: "8f9b69b28698",
    sshTarget: null,
    sshProxy: null,
  },
];

const MAC_PROBE_SHELL = `
PATH="/usr/sbin:/sbin:/usr/bin:/bin:$PATH"
ncpu=$(/usr/sbin/sysctl -n hw.ncpu 2>/dev/null || echo 1)
loads=$(/usr/sbin/sysctl -n vm.loadavg 2>/dev/null | tr -d '{}' | awk '{print $1" "$2" "$3}')
load1=$(echo "$loads" | awk '{print $1}')
load5=$(echo "$loads" | awk '{print $2}')
avail_kb=$(df -k / 2>/dev/null | awk 'NR==2{print $4}')
mem_p=$(/usr/sbin/sysctl -n kern.memorystatus_vm_pressure_level 2>/dev/null || echo 1)
builds=$(ps -eo args 2>/dev/null | grep -E '([c]argo (build|test|check)|[r]ustc |[t]auri build|[x]codebuild)' | wc -l | tr -d ' ')
runner_dir="$HOME/actions-runner-p2pcli"
installed=0
[ -f "$runner_dir/.runner" ] && installed=1
listener=$(ps -eo args 2>/dev/null | grep -E 'actions-runner-p2pcli.*Runner\.[L]istener' | wc -l | tr -d ' ')
worker=$(ps -eo args 2>/dev/null | grep -E 'actions-runner-p2pcli.*Runner\.[W]orker' | wc -l | tr -d ' ')
printf 'ncpu=%s load1=%s load5=%s avail_kb=%s mem_pressure=%s builds=%s installed=%s listener=%s worker=%s\n' \
  "$ncpu" "$load1" "$load5" "$avail_kb" "$mem_p" "$builds" "$installed" "$listener" "$worker"
`.trim();

export function parseMacProbeOutput(id, raw) {
  const kv = {};
  for (const token of String(raw ?? "").trim().split(/\s+/)) {
    const eq = token.indexOf("=");
    if (eq > 0) kv[token.slice(0, eq)] = token.slice(eq + 1);
  }
  const ncpu = Math.max(1, Number.parseInt(kv.ncpu || "0", 10) || 1);
  const load1 = Number.parseFloat(kv.load1 || "NaN");
  const load5 = Number.parseFloat(kv.load5 || "NaN");
  const availKb = Number.parseFloat(kv.avail_kb || "NaN");
  const memPressure = Number.parseInt(kv.mem_pressure || "1", 10) || 1;
  const activeBuilds = Number.parseInt(kv.builds || "0", 10) || 0;
  const runnerInstalled = kv.installed === "1";
  const runnerOnline = (Number.parseInt(kv.listener || "0", 10) || 0) > 0;
  const runnerBusy = (Number.parseInt(kv.worker || "0", 10) || 0) > 0;
  if (!Number.isFinite(load1) || !Number.isFinite(availKb)) {
    return { id, reachable: false, error: "probe_parse_failed" };
  }
  return {
    id,
    reachable: true,
    ncpu,
    load1,
    load5: Number.isFinite(load5) ? load5 : load1,
    load1Ratio: Number((load1 / ncpu).toFixed(3)),
    load5Ratio: Number(((Number.isFinite(load5) ? load5 : load1) / ncpu).toFixed(3)),
    availDiskGb: Number((availKb / 1024 / 1024).toFixed(1)),
    memPressure,
    activeBuilds,
    runnerInstalled,
    runnerOnline,
    runnerBusy,
  };
}

/**
 * 纯函数决策：在 Mac1 与 Mac2 之间选负载更轻且空闲的在线自托管 Runner；
 * 若两台均重负载、磁盘不足、正忙或未上线，自动回落 GitHub 云端（github / macos-latest）。
 */
export function chooseMacRunner(probes, thresholds = DEFAULT_LOAD_THRESHOLDS) {
  const th = { ...DEFAULT_LOAD_THRESHOLDS, ...thresholds };
  const evaluated = probes.map((p) => {
    const reasons = [];
    if (!p.reachable) {
      reasons.push(`unreachable(${p.error || "offline"})`);
    } else {
      if (!p.runnerInstalled) reasons.push("runner_not_installed");
      else if (!p.runnerOnline) reasons.push("runner_offline");
      if (p.runnerBusy) reasons.push("runner_busy");
      if (p.load1Ratio > th.maxLoad1Ratio) {
        reasons.push(`load1_high(${p.load1Ratio}>${th.maxLoad1Ratio})`);
      }
      if (p.load5Ratio > th.maxLoad5Ratio) {
        reasons.push(`load5_high(${p.load5Ratio}>${th.maxLoad5Ratio})`);
      }
      if (p.availDiskGb < th.minAvailDiskGb) {
        reasons.push(`disk_low(${p.availDiskGb}GB<${th.minAvailDiskGb}GB)`);
      }
      if (p.activeBuilds > th.maxActiveBuilds) {
        reasons.push(`active_builds(${p.activeBuilds})`);
      }
      if (p.memPressure > th.maxMemPressure) {
        reasons.push(`mem_pressure(${p.memPressure})`);
      }
    }
    const eligible = reasons.length === 0;
    const score = eligible
      ? Number((p.load1Ratio * 0.65 + p.load5Ratio * 0.25 + (p.memPressure - 1) * 0.1).toFixed(4))
      : Number.POSITIVE_INFINITY;
    return { ...p, eligible, reasons, score };
  });

  const candidates = evaluated.filter((e) => e.eligible).sort((a, b) => a.score - b.score);
  if (candidates.length > 0) {
    const picked = candidates[0];
    return {
      macRunner: picked.id,
      fallbackToCloud: false,
      reason: `选中更轻的自托管节点 ${picked.id}（load1=${picked.load1Ratio}, load5=${picked.load5Ratio}, 磁盘余 ${picked.availDiskGb}GB）`,
      evaluated,
    };
  }
  return {
    macRunner: "github",
    fallbackToCloud: true,
    reason: "两台 Mac 均不满足空闲自托管条件，自动回落 GitHub 云端 macos-latest",
    evaluated,
  };
}

function isLocalNode(node) {
  const host = os.hostname().toLowerCase();
  const user = os.userInfo().username.toLowerCase();
  return node.hostMatch.some((m) => host.includes(m) || user.includes(m));
}

function runProbeLocal(node) {
  try {
    const out = execFileSync("/bin/sh", ["-c", MAC_PROBE_SHELL], {
      encoding: "utf8",
      timeout: 8000,
    });
    return { ...parseMacProbeOutput(node.id, out), transport: "local" };
  } catch (err) {
    return { id: node.id, reachable: false, error: String(err?.message || err), transport: "local" };
  }
}

function runProbeRemote(node) {
  // 1. 优先通过 p2pcli-canary exec 探测（同局域网 9-13ms）
  const p2pBin = `${os.homedir()}/.local/bin/p2pcli-canary`;
  const p2pRes = spawnSync(p2pBin, ["exec", node.p2pTarget, "--", "/bin/sh", "-c", MAC_PROBE_SHELL], {
    encoding: "utf8",
    timeout: 12000,
  });
  if (p2pRes.status === 0 && p2pRes.stdout.includes("ncpu=")) {
    return { ...parseMacProbeOutput(node.id, p2pRes.stdout), transport: "p2pcli-canary" };
  }

  // 2. 回落局域网 SSH
  if (node.sshTarget) {
    const sshArgs = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=6"];
    if (node.sshProxy) sshArgs.push("-o", `ProxyCommand=${node.sshProxy}`);
    sshArgs.push(node.sshTarget, MAC_PROBE_SHELL);
    const sshRes = spawnSync("ssh", sshArgs, { encoding: "utf8", timeout: 12000 });
    if (sshRes.status === 0 && sshRes.stdout.includes("ncpu=")) {
      return { ...parseMacProbeOutput(node.id, sshRes.stdout), transport: "ssh" };
    }
  }

  return { id: node.id, reachable: false, error: "p2p_and_ssh_unreachable", transport: "none" };
}

export function probeMacFleet(nodes = DEFAULT_MAC_NODES) {
  return nodes.map((node) => (isLocalNode(node) ? runProbeLocal(node) : runProbeRemote(node)));
}

function parseCliArgs(argv) {
  const args = {
    repo: "ILoveBingLu/P2PCLI",
    ref: "canary/hanshou101",
    matrix: "fleet",
    targets: "",
    macRunner: "auto",
    notes: "",
    dryRun: false,
    probeOnly: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const k = argv[i];
    if (k === "--repo") args.repo = argv[++i];
    else if (k === "--ref") args.ref = argv[++i];
    else if (k === "--matrix") args.matrix = argv[++i];
    else if (k === "--targets") args.targets = argv[++i];
    else if (k === "--mac-runner") args.macRunner = argv[++i];
    else if (k === "--notes") args.notes = argv[++i];
    else if (k === "--dry-run") args.dryRun = true;
    else if (k === "--probe-only") args.probeOnly = true;
    else if (k === "-h" || k === "--help") {
      console.log(`用法: node scripts/dispatch-canary.mjs [选项]
  --matrix <fleet|fast|desktop>   构建矩阵预设（默认 fleet: Mac M4 + Win x64 + Linux x64）
  --targets <csv>                 可选自定义平台子集（如 windows-x86_64 或 darwin-aarch64,linux-x86_64）
  --mac-runner <auto|github|macmini1|macmini2|self-hosted-mac>
                                  默认 auto：自动对比 Mac1/Mac2 负载与在线态，重负载时自动回落 github 云端
  --ref <branch>                  源分支（默认 canary/hanshou101）
  --repo <owner/name>             仓库（默认 ILoveBingLu/P2PCLI）
  --notes <text>                  可选更新说明
  --dry-run                       仅试编不发布 Release（同时传给 workflow）
  --probe-only                    仅探测双 Mac 负载并打印调度决策，不触发 CI`);
      process.exit(0);
    }
  }
  return args;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const opts = parseCliArgs(process.argv.slice(2));
  let chosenMacRunner = opts.macRunner;
  if (opts.macRunner === "auto") {
    const probes = probeMacFleet();
    const decision = chooseMacRunner(probes);
    chosenMacRunner = decision.macRunner;
    console.log("=== Mac 机群实时负载探查 ===");
    for (const e of decision.evaluated) {
      if (!e.reachable) {
        console.log(`- ${e.id}: 不可达 (${e.reasons.join(", ")})`);
      } else {
        console.log(
          `- ${e.id} [${e.transport}]: load1=${e.load1}/${e.ncpu} (${e.load1Ratio}), load5=${e.load5} (${e.load5Ratio}), 磁盘余=${e.availDiskGb}GB, 编译进程=${e.activeBuilds}, 内存压力=${e.memPressure}, Runner=${e.runnerInstalled ? (e.runnerOnline ? (e.runnerBusy ? "忙碌" : "空闲在线") : "离线") : "未注册"} => ${e.eligible ? "可用" : `跳过(${e.reasons.join(", ")})`}`,
        );
      }
    }
    console.log(`调度决策：mac_runner=${decision.macRunner}（${decision.reason}）`);
  }

  const ghArgs = [
    "workflow",
    "run",
    "canary-release.yml",
    "-R",
    opts.repo,
    "--ref",
    opts.ref,
    "-f",
    `matrix=${opts.matrix}`,
    "-f",
    `mac_runner=${chosenMacRunner}`,
    "-f",
    `dry_run=${opts.dryRun ? "true" : "false"}`,
  ];
  if (opts.targets) ghArgs.push("-f", `targets=${opts.targets}`);
  if (opts.notes) ghArgs.push("-f", `notes=${opts.notes}`);

  if (opts.probeOnly) {
    console.log(`预览触发命令：gh ${ghArgs.map((a) => (a.includes(" ") ? JSON.stringify(a) : a)).join(" ")}`);
    process.exit(0);
  }

  const res = spawnSync("gh", ghArgs, { stdio: "inherit" });
  process.exit(res.status ?? 1);
}
