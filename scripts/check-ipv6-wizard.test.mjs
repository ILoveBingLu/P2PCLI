import assert from "node:assert/strict";
import { test } from "node:test";
import {
  HOTSPOT_TEST_STEPS,
  ISP_SCRIPTS,
  ROUTER_GUIDE_BRANDS,
  formatDiagnosisJson,
  formatDiagnosisMarkdown,
  getRouterGuide,
} from "../app/src/lib/ipv6Wizard.ts";

test("router guides cover major brands with three localized steps and safe fallback", () => {
  const brands = ["xiaomi", "asus", "tplink", "huawei", "openwrt", "ikuai", "isp_modem", "generic"];
  for (const id of brands) {
    const guide = getRouterGuide(id);
    assert.equal(guide.id, id);
    assert.equal(guide.steps.length, 3);
    assert.ok(guide.label.zh.length > 0 && guide.label.en.length > 0);
    for (const step of guide.steps) {
      assert.ok(step.title.zh.length > 0 && step.title.en.length > 0);
      assert.ok(step.detail.zh.length > 0 && step.detail.en.length > 0);
    }
  }
  assert.equal(getRouterGuide("zte").id, "isp_modem");
  assert.equal(getRouterGuide("unknown-vendor").id, "generic");
  assert.equal(getRouterGuide(null).id, "generic");
  assert.equal(ROUTER_GUIDE_BRANDS.length, brands.length);
});

test("hotspot control test and ISP scripts cover major Chinese carriers", () => {
  assert.equal(HOTSPOT_TEST_STEPS.length, 3);
  for (const step of HOTSPOT_TEST_STEPS) {
    assert.ok(step.title.zh.includes("第") && step.detail.zh.length > 10);
    assert.ok(step.title.en.length > 5 && step.detail.en.length > 10);
  }
  const carriers = ISP_SCRIPTS.map((s) => s.id);
  assert.deepEqual(carriers, ["telecom", "unicom", "mobile"]);
  for (const item of ISP_SCRIPTS) {
    assert.ok(item.script.zh.includes("桥接"));
    assert.ok(item.script.zh.includes("IPv6"));
    assert.ok(item.script.en.includes("Bridge"));
  }
});

test("lossless JSON and Markdown exporters include all checkup layers, TUN rules, portmap, NICs, and STUN probes", () => {
  const fullDiag = {
    rating: "一般",
    summary: "已检测代理 TUN 与随机对称 NAT",
    ipv6_addrs: [],
    ipv6_outbound: "[240e:3b0::9]:5000",
    ipv6_lan: ["fd00::8 (en0)"],
    ipv4_public: "203.0.113.25",
    nat: "symmetric",
    nat_source: "stun",
    stun_error: null,
    port_allocation: { kind: "random" },
    port_samples: [51204, 58911, 53472],
    filtering: "address_port",
    relay: "https://relay.example.com/",
    relay_connected: true,
    relay_latency_ms: 28,
    server: { state: "online" },
    notes: ["已完成双栈检测"],
    checkup: {
      health: "yellow",
      verdict_code: "tun_proxy_conflict",
      headline: "检测到 Clash TUN 接管",
      explanation: "开启物理网卡直连绑定后可绕过 TUN",
      primary_action: "bypass_tun",
      layers: [
        { id: "os", status: "ok", summary: "系统正常", detail: "macOS Automatic" },
        { id: "proxy_tun", status: "warn", summary: "TUN 接管", detail: "utun4" },
      ],
    },
    os_ipv6: {
      os: "macos",
      state: "ok",
      can_auto_fix: false,
      issues: [],
      detail: "Wi-Fi IPv6 Automatic",
    },
    router: {
      gateway_ipv4: "192.168.31.1",
      gateway_ipv6: "fe80::1",
      gateway_mac: "28:6C:07:11:22:33",
      admin_url: "http://192.168.31.1",
      brand_id: "xiaomi",
      brand_name: "小米 / 红米路由器",
      detection_source: "mac_oui",
      is_virtual_gateway: false,
    },
    tun_conflict: {
      kind: "fake_ip_swallowing_ipv6",
      suspected_software: "Clash / Mihomo",
      tun_interfaces: ["utun4"],
      has_fake_ip: true,
      default_route_is_tun: true,
      recommended_bind_iface: "en0",
      recommended_bind_ipv4: "192.168.31.88",
      recommended_bind_ipv6: null,
      clash_bypass_rules: "rules:\n  - PROCESS-NAME,p2pcli,DIRECT",
      reason: "Fake-IP active",
    },
    interfaces: [
      {
        name: "Wi-Fi",
        system_name: "en0",
        kind: "Wi-Fi 无线网卡",
        is_default: true,
        is_up: true,
        is_tun: false,
        overlay_kind: null,
        mac: "AA:BB:CC:11:22:33",
        ipv4: ["192.168.31.88/24"],
        ipv6_global: ["240e:3b0::88/64"],
        ipv6_ula: [],
        ipv6_link_local: ["fe80::1/64"],
        ipv6_temp_count: 1,
        ipv6_deprecated_count: 0,
        dns_servers: ["192.168.31.1"],
        gateway_v4: "192.168.31.1",
        gateway_v6: "fe80::1",
      },
    ],
    portmap: {
      upnp_available: true,
      nat_pmp_available: false,
      pcp_v4_available: true,
      pcp_v6_supported: true,
      mapped_v4: "203.0.113.25:7788",
      mapped_v6: "[240e:3b0::88]:7788",
      pcp_v6_lifetime_secs: 3600,
      status: "mapped",
      detail: "PCP v6 MAP ok",
    },
    stun_probes: [
      {
        server: "stun.miwifi.com:3478",
        family: "ipv6",
        mapped: "[240e:3b0::88]:40000",
        latency_ms: 17,
        error: null,
      },
    ],
    ipv6_nat_varies: false,
    birthday_punch_active: true,
    bind_physical_nic: true,
    bound_physical_ip: "192.168.31.88",
    trust_overlay_nics: true,
    route_summary: ["default via 192.168.31.1 dev en0"],
  };

  const jsonText = formatDiagnosisJson(fullDiag, "pk_test_123");
  const parsed = JSON.parse(jsonText);
  assert.equal(parsed.public_key, "pk_test_123");
  assert.equal(parsed.diagnosis.router.brand_id, "xiaomi");
  assert.equal(parsed.diagnosis.portmap.pcp_v6_supported, true);

  const md = formatDiagnosisMarkdown(fullDiag, "pk_test_123");
  for (const needle of [
    "pk_test_123",
    "tun_proxy_conflict",
    "小米 / 红米路由器",
    "PROCESS-NAME,p2pcli,DIRECT",
    "PCPv6=是",
    "51204 -> 58911 -> 53472",
    "stun.miwifi.com:3478",
    "240e:3b0::88/64",
    "default via 192.168.31.1 dev en0",
  ]) {
    assert.ok(md.includes(needle), `Markdown missing: ${needle}`);
  }

  // Minimal legacy fallback fixture should also serialize without throwing
  const minDiag = {
    rating: "好",
    summary: "有公网 IPv6",
    ipv6_addrs: ["240e::1"],
    ipv4_public: null,
    nat: "unknown",
    nat_source: "none",
    stun_error: null,
    relay: null,
    relay_connected: false,
    relay_latency_ms: null,
    notes: [],
  };
  assert.ok(formatDiagnosisMarkdown(minDiag, null).includes("240e::1"));
  assert.equal(JSON.parse(formatDiagnosisJson(minDiag, null)).diagnosis.rating, "好");
});
