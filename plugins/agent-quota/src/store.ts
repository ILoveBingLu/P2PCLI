// 插件自己的数据，都在 storage 里（权限 storage）。只存护栏状态和探针缓存，不存任何凭据。
//   guard:<设备 id>  这台设备的 Tier-1 授权、冷却、熔断和上次探针结果（DeviceGuardState）

import { storage } from "@p2pcli/plugin-sdk";
import { defaultGuardState, normalizeGuardState, type DeviceGuardState } from "./quota/guard.ts";

const guardKey = (deviceId: string) => `guard:${deviceId}`;

export async function loadGuard(deviceId: string): Promise<DeviceGuardState> {
  const raw = await storage.get(guardKey(deviceId));
  return raw === null ? defaultGuardState() : normalizeGuardState(raw);
}

export async function saveGuard(deviceId: string, state: DeviceGuardState): Promise<void> {
  await storage.set(guardKey(deviceId), state);
}

/**
 * 读出来、改、再存。storage 没有“比较后再写”，侧栏和设备页同时改时后存的赢；
 * 探针那边另外用 attempt_id 认出抢跑（见 probe-run.ts）。
 */
export async function updateGuard(deviceId: string, fn: (s: DeviceGuardState) => void): Promise<DeviceGuardState> {
  const state = await loadGuard(deviceId);
  fn(state);
  await saveGuard(deviceId, state);
  return state;
}
