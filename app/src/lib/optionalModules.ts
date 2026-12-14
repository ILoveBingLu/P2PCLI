import type { ModuleId, ModuleView } from "../api";

/** 判断子模块是否支持当前平台（桌面或手机）。 */
export function modulePlatformSupported(
  mod: Pick<ModuleView, "platforms">,
  mobile: boolean,
): boolean {
  return mobile ? mod.platforms.mobile : mod.platforms.desktop;
}

/** 返回当前平台下所有已启用的可选子模块。 */
export function enabledOptionalModules(
  modules: readonly ModuleView[],
  mobile: boolean,
): ModuleView[] {
  return modules.filter((mod) => mod.enabled && modulePlatformSupported(mod, mobile));
}

/** 仅当至少有一个可选子模块在当前平台启用时，侧边栏／首页才挂出集中入口区。 */
export function shouldShowModuleSection(
  modules: readonly ModuleView[],
  mobile: boolean,
): boolean {
  return enabledOptionalModules(modules, mobile).length > 0;
}

/** 首次开启带风险提示的子模块前需要弹出确认摘要。 */
export function needsRiskConfirmation(
  mod: Pick<ModuleView, "enabled" | "risk_acknowledged" | "risk_notice">,
  nextEnabled: boolean,
): boolean {
  if (!nextEnabled || mod.enabled || mod.risk_acknowledged) {
    return false;
  }
  return Boolean(mod.risk_notice && mod.risk_notice.trim().length > 0);
}

/** 若当前打开的子模块已被停用或不受当前平台支持，自动清除激活焦点。 */
export function resolveActiveModuleId(
  activeId: ModuleId | null,
  modules: readonly ModuleView[],
  mobile: boolean,
): ModuleId | null {
  if (!activeId) return null;
  const match = enabledOptionalModules(modules, mobile).find((mod) => mod.id === activeId);
  return match ? match.id : null;
}
