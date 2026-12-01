import type { Diagnosis, TunConflict } from "../api";

export interface LocalizedText {
  zh: string;
  en: string;
}

export interface RouterStep {
  title: LocalizedText;
  detail: LocalizedText;
}

export interface RouterGuide {
  id: string;
  label: LocalizedText;
  defaultUrlHint: string;
  steps: RouterStep[];
}

const ROUTER_GUIDES: Record<string, RouterGuide> = {
  xiaomi: {
    id: "xiaomi",
    label: { zh: "小米 / 红米路由器", en: "Xiaomi / Redmi Router" },
    defaultUrlHint: "http://192.168.31.1 或 miwifi.com",
    steps: [
      {
        title: { zh: "1. 登录路由器后台并进入 IPv6 页面", en: "1. Open Router Admin -> IPv6" },
        detail: {
          zh: "打开后台后进入「常用设置」→「上网设置」，向下滚动找到「IPv6 网络设置」并打开开关。",
          en: "Open Common Settings -> Internet Settings, scroll down to IPv6 Network Settings, and turn IPv6 on.",
        },
      },
      {
        title: { zh: "2. 选择 Native（原生）模式", en: "2. Select Native Mode" },
        detail: {
          zh: "若路由器自己拨号，模式选「Native」并开启「自动配置 IPv6 地址（SLAAC / DHCPv6）」；若做二级路由，尝试「桥接 / Passthrough（透传）」。",
          en: "Choose Native with Auto Config (SLAAC / DHCPv6) if this router dials PPPoE, or Passthrough if behind another router.",
        },
      },
      {
        title: { zh: "3. 检查防火墙并保存生效", en: "3. Check Firewall & Apply" },
        detail: {
          zh: "若选项中有「IPv6 防火墙 / SPI」，为避免 UDP 打洞入站被挡，可适度放宽或关闭严苛入站拦截，点击「应用」后等 10 秒点本页重新检测。",
          en: "Relax or disable strict IPv6 SPI inbound filtering if available so P2P UDP hole-punching works, apply, wait 10s, and re-run checkup.",
        },
      },
    ],
  },
  asus: {
    id: "asus",
    label: { zh: "华硕（ASUS）路由器", en: "ASUS Router" },
    defaultUrlHint: "http://192.168.50.1 或 router.asus.com",
    steps: [
      {
        title: { zh: "1. 进入「IPv6」联机设置", en: "1. Open IPv6 Settings" },
        detail: {
          zh: "登录后台后，在左侧高级设置菜单里找到「IPv6」，将联机类型切换为「Native（原生）」。",
          en: "In Advanced Settings -> IPv6, switch Connection Type from Disabled to Native.",
        },
      },
      {
        title: { zh: "2. 开启 DHCP-PD 与自动前缀分配", en: "2. Enable DHCP-PD & Auto Prefix" },
        detail: {
          zh: "确认开启「DHCP-PD（前缀代理）」、局域网接口设为「Stateless（无状态）」或「Stateless + Stateful」，让电脑拿到 240x 开头的公网 IPv6。",
          en: "Enable DHCP-PD and set LAN autoconfiguration to Stateless (SLAAC) so devices receive global IPv6 addresses.",
        },
      },
      {
        title: { zh: "3. 调整「防火墙 → 一般设置」中的 IPv6 防火墙", en: "3. Adjust IPv6 Firewall" },
        detail: {
          zh: "进入「防火墙」→「一般设置」，若「启用 IPv6 防火墙」导致只能出不能进，可暂时关闭或为本机放行 UDP 入站端口后保存应用。",
          en: "Under Firewall -> General, allow inbound UDP traffic (or temporarily disable strict IPv6 firewall) before saving and re-testing.",
        },
      },
    ],
  },
  tplink: {
    id: "tplink",
    label: { zh: "TP-Link 路由器", en: "TP-Link Router" },
    defaultUrlHint: "http://192.168.1.1 或 tplogin.cn",
    steps: [
      {
        title: { zh: "1. 进入「高级设置 → 网络参数 → IPv6 设置」", en: "1. Open Advanced -> Network -> IPv6" },
        detail: {
          zh: "打开路由器管理页面，切换顶部或左侧「路由设置 / 高级设置」→「IPv6 设置」，勾选开启 IPv6。",
          en: "Navigate to Advanced -> Network -> IPv6 Settings and enable IPv6.",
        },
      },
      {
        title: { zh: "2. 联网方式选「宽带拨号 / DHCPv6」或「桥模式」", en: "2. Pick PPPoE / Dynamic IP (DHCPv6) or Pass-Through" },
        detail: {
          zh: "光猫已改桥接由路由拨号时，勾选「自动获取 / 复用 IPv4 拨号」，LAN 口选「SLAAC + RDNSS」或「DHCPv6 代理」；若光猫拨号可选「IPv6 桥（Passthrough）」。",
          en: "Select Dynamic IP / SLAAC+DHCPv6 when dialing PPPoE on the router, or Pass-Through if the ISP modem handles dialing.",
        },
      },
      {
        title: { zh: "3. 开启 UPnP 并保存", en: "3. Enable UPnP & Save" },
        detail: {
          zh: "顺手在「应用管理 → UPnP」确认已开启，保存设置等待路由器重新下发 RA 广播，再点本页「重新检测」。",
          en: "Confirm UPnP is enabled under Applications, save changes, wait a few seconds for RA broadcast, and click Re-run.",
        },
      },
    ],
  },
  huawei: {
    id: "huawei",
    label: { zh: "华为 / 荣耀路由器", en: "Huawei / Honor Router" },
    defaultUrlHint: "http://192.168.3.1",
    steps: [
      {
        title: { zh: "1. 打开「更多功能 → 网络设置 → IPv6」", en: "1. Open More Features -> Network -> IPv6" },
        detail: {
          zh: "进入华为路由网页后台后点顶部「更多功能」，在左侧展开「网络设置」→「IPv6」。",
          en: "Open More Features -> Network Settings -> IPv6 in the Huawei/Honor web portal.",
        },
      },
      {
        title: { zh: "2. 打开 IPv6 开关并选「DHCPv6 + SLAAC」", en: "2. Turn On IPv6 & DHCPv6 + SLAAC" },
        detail: {
          zh: "开启「IPv6 功能」，上网方式设为「DHCPv6」（或路由桥接 / AP 模式下由上级光猫下发），分配方式选「自动」。",
          en: "Toggle IPv6 on, choose DHCPv6 (or auto prefix delegation), and keep LAN IPv6 assignment automatic.",
        },
      },
      {
        title: { zh: "3. 保存后刷新本机网络", en: "3. Save & Refresh Adapter" },
        detail: {
          zh: "点击「保存」；若电脑仍只有 fe80:: 本地地址，可断开重连 Wi-Fi 或等待约 15 秒再点「重新检测」。",
          en: "Click Save. Reconnect Wi-Fi or wait ~15 seconds for Router Advertisements, then re-run checkup.",
        },
      },
    ],
  },
  openwrt: {
    id: "openwrt",
    label: { zh: "OpenWrt / 软路由", en: "OpenWrt Router" },
    defaultUrlHint: "http://192.168.1.1",
    steps: [
      {
        title: { zh: "1. 检查 WAN6 与 LAN DHCPv6/RA 设置", en: "1. Check WAN6 & LAN RA/DHCPv6" },
        detail: {
          zh: "进入「网络 → 接口」，确认 WAN6（DHCPv6 客户端）正常拿到 `/60` 或 `/64` IPv6-PD 前缀，LAN 口「DHCP 服务器 → IPv6 设置」开启路由通告与 DHCPv6（推荐混合模式/服务器模式，勿设仅禁用或仅本地 ULA）。",
          en: "Under Network -> Interfaces, ensure WAN6 obtains an IPv6-PD prefix and LAN RA/DHCPv6 server distributes global prefixes.",
        },
      },
      {
        title: { zh: "2. 关闭仅本地 NAT6 或检查 Passwall/OpenClash IPv6 劫持", en: "2. Check NAT6 / Proxy IPv6 Hijack" },
        detail: {
          zh: "若软路由装有 OpenClash / Passwall / SSRPlus，请勿把所有 IPv6 流量丢弃（禁用 IPv6 解析），而是启用直连绕过或放行大陆 IPv6。",
          en: "If running OpenClash/Passwall on OpenWrt, do not drop or fake-ip all IPv6; allow direct/bypass rules for domestic & P2P traffic.",
        },
      },
      {
        title: { zh: "3. 防火墙放行 WAN→LAN 相关转发或开启 FullCone/PCP", en: "3. Allow P2P UDP / PCP on Firewall" },
        detail: {
          zh: "安装并启用 `miniupnpd`（支持 NAT-PMP/PCP）可显著提升打洞与 IPv6 开孔成功率，保存应用后重新检测。",
          en: "Enabling `miniupnpd` with PCP/UPnP or relaxing strict WAN6 UDP drops lets peers connect directly.",
        },
      },
    ],
  },
  ikuai: {
    id: "ikuai",
    label: { zh: "爱快（iKuai）软路由", en: "iKuai Router" },
    defaultUrlHint: "http://192.168.1.1",
    steps: [
      {
        title: { zh: "1. 开启「网络设置 → IPv6 → IPv6 配置」", en: "1. Open Network -> IPv6 Config" },
        detail: {
          zh: "进入爱快后台，在「网络设置 → IPv6 → IPv6 设置」里绑定对应外网口，协议选「SLAAC / DHCPv6」并勾选请求 PD 前缀。",
          en: "Under Network Settings -> IPv6, bind the WAN interface with DHCPv6/SLAAC and request a PD prefix.",
        },
      },
      {
        title: { zh: "2. 开启内网 IPv6 前缀分配", en: "2. Enable LAN IPv6 Prefix Delegation" },
        detail: {
          zh: "在同一页面切换到「内网配置」，勾选将外网获取的 PD 前缀分派给 lan1，模式选「无状态 + 有状态」。",
          en: "In LAN IPv6 configuration, bind the delegated PD prefix to your LAN interface using Stateless + Stateful mode.",
        },
      },
      {
        title: { zh: "3. 确认 UPnP / FullCone NAT 已启用", en: "3. Enable UPnP / FullCone NAT" },
        detail: {
          zh: "进入「高级应用 → UPnP」与「流控分流」，确保开启 UPnP 与 FullCone（完全圆锥型 NAT），提升 IPv4+IPv6 双栈直连率。",
          en: "Enable UPnP and FullCone NAT settings to maximize dual-stack direct connection success.",
        },
      },
    ],
  },
  isp_modem: {
    id: "isp_modem",
    label: { zh: "光猫 / 运营商网关（建议改桥接）", en: "ISP Optical Modem / Bridge Guide" },
    defaultUrlHint: "http://192.168.1.1",
    steps: [
      {
        title: { zh: "1. 优先让光猫工作在「桥接（Bridge）」模式", en: "1. Prefer Bridge Mode on ISP Modem" },
        detail: {
          zh: "运营商光猫自带路由往往把 IPv6 防火墙写死为「全拦截」且不支持 FullCone。建议联系装维或用超级管理员将光猫改为桥接，交由下方自有路由器拨号。",
          en: "ISP modems often hard-block inbound IPv6 and force symmetric NAT. Ask your ISP to switch the optical modem to Bridge mode.",
        },
      },
      {
        title: { zh: "2. 若必须光猫拨号，开启 IPv4+IPv6 双栈并关 IPv6 防火墙", en: "2. Enable Dual-Stack & Relax IPv6 Firewall" },
        detail: {
          zh: "在光猫「网络 → 宽带设置」里把 IP 协议版本改成「IPv4&IPv6」，在「安全 → 防火墙」把安全级调为低或关闭 SPI IPv6 拦截。",
          en: "Switch broadband WAN mode to IPv4&IPv6 Dual-Stack and lower or disable SPI IPv6 firewall blocking.",
        },
      },
      {
        title: { zh: "3. 确认光猫开启 LAN 侧 IPv6 与 RA 通告", en: "3. Enable LAN RA / DHCPv6 on Modem" },
        detail: {
          zh: "确保二级路由器模式改为「有线中继（AP 模式）」或开启路由器 IPv6 透传，否则光猫下发的 `/64` 前缀无法到达电脑。",
          en: "If keeping an extra router behind the modem, switch the secondary router to AP mode or IPv6 Passthrough so prefixes reach your PC.",
        },
      },
    ],
  },
  generic: {
    id: "generic",
    label: { zh: "通用路由器排查步骤", en: "Generic Router Checklist" },
    defaultUrlHint: "http://192.168.1.1 或网关地址",
    steps: [
      {
        title: { zh: "1. 打开路由器后台，在「网络 / 高级设置」中开启 IPv6", en: "1. Open Router Admin -> Enable IPv6" },
        detail: {
          zh: "查找「IPv6 设置」，类型选「Native / 自动获取 / SLAAC+DHCPv6」；若是二级路由器，切换为「透传 / 桥接 / AP 模式」。",
          en: "Enable IPv6 using Native / DHCPv6 / SLAAC (or Passthrough / AP mode if behind an ISP modem router).",
        },
      },
      {
        title: { zh: "2. 放行 UDP 与 IPv6 入站打洞流量（并开启 UPnP）", en: "2. Allow IPv6 P2P & Enable UPnP" },
        detail: {
          zh: "部分路由器默认开着「严格 IPv6 防火墙 / SPI」只允许内网主动访问外面，不让打洞包进来；适当调低安全级别并开启 UPnP / PCP。",
          en: "Disable overly strict IPv6 SPI inbound drop rules if present and enable UPnP / PCP for port mapping.",
        },
      },
      {
        title: { zh: "3. 用「手机 5G 热点 10 秒对照」快速排除运营商问题", en: "3. Run the 10-Second 5G Hotspot Control Test" },
        detail: {
          zh: "电脑临时切连手机热点测一次：热点绿灯而家里红灯，说明就是路由器或光猫还没配置好；两者都无 IPv6，可复制下方话术联系运营商开通双栈。",
          en: "Test with a 5G phone hotspot: if hotspot turns green while Wi-Fi fails, the issue is definitely your router/modem.",
        },
      },
    ],
  },
};

export const ROUTER_GUIDE_BRANDS: RouterGuide[] = [
  ROUTER_GUIDES.xiaomi,
  ROUTER_GUIDES.asus,
  ROUTER_GUIDES.tplink,
  ROUTER_GUIDES.huawei,
  ROUTER_GUIDES.openwrt,
  ROUTER_GUIDES.ikuai,
  ROUTER_GUIDES.isp_modem,
  ROUTER_GUIDES.generic,
];

export function getRouterGuide(brandId?: string | null): RouterGuide {
  if (!brandId) return ROUTER_GUIDES.generic;
  const key = brandId.toLowerCase();
  if (key === "zte") return ROUTER_GUIDES.isp_modem;
  return ROUTER_GUIDES[key] ?? ROUTER_GUIDES.generic;
}

export const HOTSPOT_TEST_STEPS: RouterStep[] = [
  {
    title: { zh: "第 1 步：手机开热点（确保移动数据是 4G/5G）", en: "Step 1: Turn on 4G/5G Phone Hotspot" },
    detail: {
      zh: "三大运营商的手机蜂窝网络默认均自带原生公网 IPv6。打开手机个人热点（别用手机连同一个 Wi-Fi 中继），让电脑连上去。",
      en: "Cellular 4G/5G networks almost always provide native IPv6. Disconnect home Wi-Fi and connect your computer to your phone's hotspot.",
    },
  },
  {
    title: { zh: "第 2 步：点击下方「重新检测」只需 10 秒", en: "Step 2: Click Re-run Checkup (10s)" },
    detail: {
      zh: "无需重启软件，连上热点后直接在本弹窗点击「重新检测」。",
      en: "Without restarting the app, click Re-run Checkup here.",
    },
  },
  {
    title: { zh: "第 3 步：看对照结论", en: "Step 3: Read the Control Result" },
    detail: {
      zh: "热点测出绿灯/公网 IPv6 → 本机系统完全正常，100% 是家里路由器/光猫问题，按上方 3 步开启即可；热点依然无 IPv6 → 请看层 1「系统修复」或检查代理软件是否在接管所有流量。",
      en: "Hotspot turns Green -> OS & P2PCLI are healthy and the home router/modem is blocking IPv6. Hotspot also fails -> check OS IPv6 repair or proxy TUN software.",
    },
  },
];

export interface IspScript {
  id: string;
  carrier: LocalizedText;
  hotline: string;
  script: LocalizedText;
}

export const ISP_SCRIPTS: IspScript[] = [
  {
    id: "telecom",
    carrier: { zh: "中国电信（10000）", en: "China Telecom (10000)" },
    hotline: "10000",
    script: {
      zh: "你好，我需要报障处理家里的宽带网络（账号：你的宽带账号）。家里需要开启 IPv4 + IPv6 双栈公网前缀下发，并麻烦把光猫改为「桥接模式（Bridge）」，由我自己的路由器拨号。如果目前只开了 IPv4，请帮我在局端工单里启用 IPv6（DHCPv6-PD）并下发，谢谢！",
      en: "Hello, please enable IPv4 + IPv6 Dual-Stack (DHCPv6-PD) on my home broadband account and switch my optical modem to Bridge mode so my own router can dial PPPoE cleanly. Thank you!",
    },
  },
  {
    id: "unicom",
    carrier: { zh: "中国联通（10010）", en: "China Unicom (10010)" },
    hotline: "10010",
    script: {
      zh: "你好，我申请给我名下的联通宽带开启原生 IPv6 双栈下发（DHCPv6-PD），并请转接装维师傅把光猫改成「桥接模式」，取消光猫侧的 IPv6 严格防火墙拦截，麻烦帮我登记处理，谢谢！",
      en: "Hello, please activate native IPv6 Dual-Stack prefix delegation (DHCPv6-PD) for my China Unicom broadband line and arrange a technician to switch my optical modem to Bridge mode. Thank you!",
    },
  },
  {
    id: "mobile",
    carrier: { zh: "中国移动（10086）", en: "China Mobile (10086)" },
    hotline: "10086",
    script: {
      zh: "你好，我家里需要用移动宽带的原生 IPv6 直连办公/远程访问设备。目前路由器或光猫获取不到公网 IPv6，或者只能出不能进。请帮我核查宽带账号是否已开通 IPv4+IPv6 双栈下发，并安排装维把光猫改成桥接模式（或关闭光猫 IPv6 防火墙严格拦截），谢谢！",
      en: "Hello, I need native IPv6 dual-stack connectivity on my China Mobile broadband line for remote work. Please verify IPv4+IPv6 dual-stack provisioning and ask a technician to switch the optical modem to Bridge mode or disable strict IPv6 firewall blocking. Thank you!",
    },
  },
];

export function formatDiagnosisJson(d: Diagnosis, publicKey: string | null): string {
  return JSON.stringify(
    {
      exported_at: new Date().toISOString(),
      public_key: publicKey,
      diagnosis: d,
    },
    null,
    2,
  );
}

function yesNo(v: boolean | undefined | null): string {
  if (v === true) return "是";
  if (v === false) return "否";
  return "未知";
}

function formatPortAlloc(d: Diagnosis): string {
  if (!d.port_allocation) return "未测出";
  if (d.port_allocation.kind === "same") return "端口复用（same，与打洞前一致）";
  if (d.port_allocation.kind === "sequential") return `按步长递增（sequential, +${d.port_allocation.step}）`;
  return "随机端口（random）";
}

function formatServerStatus(d: Diagnosis): string {
  const s = d.server;
  if (!s) return "未配置";
  if (s.state === "online") return "在线（online）";
  if (s.state === "connecting") return "连接中（connecting）";
  if (s.state === "none") return "未启用";
  if (s.state === "offline") return `离线（${s.error}）`;
  return String((s as { state?: string }).state ?? "未知");
}

function tunLines(tun: TunConflict): string[] {
  return [
    `- **冲突类型**: \`${tun.kind}\`（疑似软件：${tun.suspected_software}）`,
    `- **TUN 网卡**: ${tun.tun_interfaces.length ? tun.tun_interfaces.join(", ") : "无"}`,
    `- **Fake-IP（198.18.0.0/15）**: ${yesNo(tun.has_fake_ip)}`,
    `- **默认路由落在 TUN**: ${yesNo(tun.default_route_is_tun)}`,
    `- **推荐直连绑定网卡**: ${tun.recommended_bind_iface ?? "未识别"} (${tun.recommended_bind_ipv4 ?? "无 IPv4"} / ${tun.recommended_bind_ipv6 ?? "无 IPv6"})`,
    `- **说明**: ${tun.reason}`,
    "",
    "```yaml",
    tun.clash_bypass_rules.trimEnd(),
    "```",
  ];
}

export function formatDiagnosisMarkdown(d: Diagnosis, publicKey: string | null): string {
  const lines: string[] = [];
  lines.push("# P2PCLI 网络与 IPv6 五层体检报告");
  lines.push("");
  lines.push(`- **导出时间**: ${new Date().toISOString()}`);
  lines.push(`- **本机公钥**: \`${publicKey ?? "未知"}\``);
  lines.push(`- **综合评级**: ${d.rating} — ${d.summary}`);
  if (d.checkup) {
    lines.push(
      `- **一线结论**: [${d.checkup.health.toUpperCase()} / ${d.checkup.verdict_code}] ${d.checkup.headline}`,
    );
    lines.push(`- **原因与建议**: ${d.checkup.explanation}`);
    lines.push(`- **推荐主动作**: \`${d.checkup.primary_action}\``);
  }
  lines.push("");

  if (d.checkup?.layers?.length) {
    lines.push("## 五层结构化体检");
    lines.push("| 层级 | 状态 | 摘要 | 详情 |");
    lines.push("| --- | --- | --- | --- |");
    for (const layer of d.checkup.layers) {
      lines.push(`| ${layer.id} | ${layer.status} | ${layer.summary} | ${layer.detail} |`);
    }
    lines.push("");
  }

  lines.push("## 直连加速策略与本机状态");
  lines.push(`- **直连流量绑定物理网卡绕过代理**: ${yesNo(d.bind_physical_nic)}${d.bound_physical_ip ? `（当前绑定 ${d.bound_physical_ip}）` : ""}`);
  lines.push(`- **信任已有组网虚拟网卡（Tailscale/EasyTier/WireGuard）**: ${yesNo(d.trust_overlay_nics)}`);
  if (d.os_ipv6) {
    lines.push(`- **OS 层 IPv6 状态（${d.os_ipv6.os}）**: ${d.os_ipv6.state}（可一键修复：${yesNo(d.os_ipv6.can_auto_fix)}）— ${d.os_ipv6.detail}`);
    if (d.os_ipv6.issues.length) {
      for (const issue of d.os_ipv6.issues) {
        lines.push(`  - 问题：${issue}`);
      }
    }
  }
  lines.push("");

  if (d.router) {
    lines.push("## 默认网关与路由器识别");
    lines.push(`- **品牌识别**: ${d.router.brand_name}（\`${d.router.brand_id}\`，依据：${d.router.detection_source}${d.router.is_virtual_gateway ? "，虚拟/代理网关" : ""}）`);
    lines.push(`- **网关 IPv4 / IPv6**: ${d.router.gateway_ipv4 ?? "无"} / ${d.router.gateway_ipv6 ?? "无"}`);
    lines.push(`- **网关 MAC**: ${d.router.gateway_mac ?? "无"}`);
    lines.push(`- **管理后台地址**: ${d.router.admin_url ?? "无"}`);
    lines.push("");
  }

  if (d.tun_conflict) {
    lines.push("## 代理 TUN / Fake-IP 冲突");
    lines.push(...tunLines(d.tun_conflict));
    lines.push("");
  }

  lines.push("## 地址、NAT 与端口映射详情");
  lines.push(`- **公网 IPv6 地址**: ${d.ipv6_addrs.length ? d.ipv6_addrs.join(", ") : "无"}`);
  lines.push(`- **IPv6 NAT66 出口 / 对外变化**: ${d.ipv6_outbound ?? "无"} / ${d.ipv6_nat_varies === null || d.ipv6_nat_varies === undefined ? "未知" : d.ipv6_nat_varies ? "随目标变化（对称 NAT66）" : "不变（锥形 NAT66）"}`);
  lines.push(`- **内网 IPv6（ULA）**: ${d.ipv6_lan?.length ? d.ipv6_lan.join(", ") : "无"}`);
  lines.push(`- **公网 IPv4**: ${d.ipv4_public ?? "未知"}`);
  lines.push(`- **IPv4 NAT 类型 / 来源**: ${d.nat}（${d.nat_source}）`);
  lines.push(`- **IPv4 端口分配规律**: ${formatPortAlloc(d)}`);
  lines.push(`- **端口采样序列**: ${d.port_samples?.length ? d.port_samples.join(" -> ") : "无"}`);
  lines.push(`- **包过滤策略**: ${d.filtering ?? "未知"}`);
  lines.push(`- **随机端口生日悖论并发打洞**: ${yesNo(d.birthday_punch_active)}`);
  lines.push(`- **中继状态**: ${d.relay ?? "无"}（${d.relay_connected ? "已连上" : "未连上"}${d.relay_latency_ms != null ? `，${d.relay_latency_ms} ms` : ""}）`);
  lines.push(`- **牵线服务器**: ${formatServerStatus(d)}`);
  if (d.stun_error) {
    lines.push(`- **STUN 错误**: ${d.stun_error}`);
  }
  if (d.portmap) {
    lines.push(`- **网关开孔（Portmap）**: status=${d.portmap.status}, UPnP=${yesNo(d.portmap.upnp_available)}, NAT-PMP=${yesNo(d.portmap.nat_pmp_available)}, PCPv4=${yesNo(d.portmap.pcp_v4_available)}, PCPv6=${yesNo(d.portmap.pcp_v6_supported)} | v4=${d.portmap.mapped_v4 ?? "无"}, v6=${d.portmap.mapped_v6 ?? "无"}${d.portmap.pcp_v6_lifetime_secs != null ? ` (租约 ${d.portmap.pcp_v6_lifetime_secs}s)` : ""} — ${d.portmap.detail}`);
  }
  lines.push("");

  if (d.stun_probes?.length) {
    lines.push("## STUN 与双栈反射探测明细");
    lines.push("| 节点 | 协议族 | 观测映射地址 | 延迟(ms) | 错误 |");
    lines.push("| --- | --- | --- | --- | --- |");
    for (const p of d.stun_probes) {
      lines.push(`| ${p.server} | ${p.family} | ${p.mapped ?? "-"} | ${p.latency_ms ?? "-"} | ${p.error ?? "-"} |`);
    }
    lines.push("");
  }

  if (d.interfaces?.length) {
    lines.push("## 本机活跃网卡明细");
    for (const nic of d.interfaces) {
      const tags = [
        nic.is_default ? "默认路由" : null,
        nic.is_tun ? "TUN" : null,
        nic.overlay_kind ? `Overlay:${nic.overlay_kind}` : null,
      ]
        .filter(Boolean)
        .join(", ");
      lines.push(`### ${nic.name} (${nic.system_name} · ${nic.kind}${tags ? ` · ${tags}` : ""})`);
      lines.push(`- MAC: ${nic.mac ?? "无"} | Gateway v4/v6: ${nic.gateway_v4 ?? "-"} / ${nic.gateway_v6 ?? "-"}`);
      lines.push(`- IPv4: ${nic.ipv4.length ? nic.ipv4.join(", ") : "无"}`);
      lines.push(`- IPv6 公网: ${nic.ipv6_global.length ? nic.ipv6_global.join(", ") : "无"}（临时 ${nic.ipv6_temp_count}，过期 ${nic.ipv6_deprecated_count}）`);
      lines.push(`- IPv6 内网(ULA) / 本地(fe80): ${nic.ipv6_ula.join(", ") || "无"} / ${nic.ipv6_link_local.join(", ") || "无"}`);
      lines.push(`- DNS: ${nic.dns_servers.length ? nic.dns_servers.join(", ") : "无"}`);
    }
    lines.push("");
  }

  if (d.route_summary?.length) {
    lines.push("## 路由摘要");
    for (const r of d.route_summary) lines.push(`- ${r}`);
    lines.push("");
  }

  if (d.notes?.length) {
    lines.push("## 原始诊断说明");
    for (const n of d.notes) lines.push(`- ${n}`);
  }

  return lines.join("\n");
}
