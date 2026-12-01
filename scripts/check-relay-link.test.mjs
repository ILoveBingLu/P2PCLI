import assert from "node:assert/strict";
import { test } from "node:test";
import {
  buildRelayLink,
  canonicalRelayKey,
  extractRelayLink,
  normalizeFingerprint,
  parsePairLink,
  parseRelayLink,
  relayEntryFromShare,
  upsertRelayEntry,
} from "../app/src/lib/pairLink.ts";

test("extractRelayLink stops on whitespace and Chinese/ASCII punctuation", () => {
  const link = "p2pcli://relay?url=https%3A%2F%2F1.2.3.4%3A8443&token=rly_abc&screen=1";
  const text = `试试这个中继：${link}（来自群聊）`;
  assert.equal(extractRelayLink(text), link);
  assert.equal(extractRelayLink("没有链接"), null);
});

test("buildRelayLink and parseRelayLink roundtrip all fields", () => {
  const fp = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
  const link = buildRelayLink({
    url: "https://[240e::1]:8443",
    token: "secret-1",
    tls_fingerprint: `SHA256:${fp.toUpperCase()}`,
    name: "香港节点",
    allow_screen: true,
    max_screen_mbps: 18,
    quic_port: 7842,
  });
  assert.ok(link.startsWith("p2pcli://relay?"));

  const parsed = parseRelayLink(`分享：${link}（自建）`);
  assert.deepEqual(parsed, {
    url: "https://[240e::1]:8443",
    token: "secret-1",
    tls_fingerprint: fp,
    name: "香港节点",
    allow_screen: true,
    max_screen_mbps: 18,
    quic_port: 7842,
  });
});

test("parseRelayLink handles defaults, screen=0, and rejects invalid inputs", () => {
  const minimal = parseRelayLink("p2pcli://relay?url=https://relay.example.com&screen=0");
  assert.deepEqual(minimal, {
    url: "https://relay.example.com",
    token: null,
    tls_fingerprint: null,
    name: "relay.example.com",
    allow_screen: false,
    max_screen_mbps: null,
    quic_port: null,
  });

  assert.equal(parseRelayLink("p2pcli://pair?code=123456789&pw=a&id=b"), null);
  assert.equal(parseRelayLink("p2pcli://relay?token=onlytoken"), null);
  assert.equal(parseRelayLink("p2pcli://relay?url=ftp://1.2.3.4"), null);
  assert.equal(parseRelayLink("p2pcli://relay?url=https://1.2.3.4&fp=short"), null);
  assert.equal(normalizeFingerprint("AA:BB:CC"), null);
  assert.ok(parsePairLink("p2pcli://pair?code=123456789&pw=abc&id=x"));
});

test("relayEntryFromShare and upsertRelayEntry deduplicate canonical hosts", () => {
  assert.equal(canonicalRelayKey("https://Relay.Example.com./"), "https://relay.example.com:443");
  assert.equal(canonicalRelayKey("https://[240e::1]:8443"), "https://[240e::1]:8443");

  const first = relayEntryFromShare(parseRelayLink("p2pcli://relay?url=https://relay.example.com&name=First&token=t1"));
  const updated = relayEntryFromShare(parseRelayLink("p2pcli://relay?url=https://relay.example.com:443/&name=Updated&token=t2"));
  const other = relayEntryFromShare(parseRelayLink("p2pcli://relay?url=https://1.2.3.4:8443&name=Other"));

  const pool1 = upsertRelayEntry([], first);
  assert.equal(pool1.length, 1);
  const pool2 = upsertRelayEntry(pool1, updated);
  assert.equal(pool2.length, 1);
  assert.equal(pool2[0].name, "Updated");
  assert.equal(pool2[0].token, "t2");
  const pool3 = upsertRelayEntry(pool2, other);
  assert.equal(pool3.length, 2);
});
