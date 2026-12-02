export type ScreenDropZone = "inbox" | "focus";

/**
 * Tauri onDragDropEvent gives physical coordinates inside the webview while
 * window.innerWidth is CSS pixels; convert via devicePixelRatio to classify
 * left half ("inbox", default) vs right half ("focus").
 */
export function pickScreenDropZone(
  posX: number | undefined | null,
  windowWidth: number,
  dpr = 1,
): ScreenDropZone {
  if (typeof posX !== "number" || !Number.isFinite(posX) || windowWidth <= 0) {
    return "inbox";
  }
  const scale = typeof dpr === "number" && Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
  const logicalX = posX / scale;
  return logicalX >= windowWidth * 0.5 ? "focus" : "inbox";
}
