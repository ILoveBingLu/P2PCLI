/**
 * 窗口藏起来时（最小化，或者被别的窗口完全盖住）在 <html> 上挂 data-hidden，styles.css 里据此停掉循环动画和过渡。
 * macOS 的 WebKit 在页面看不见时，不回收「带着动画被拿掉」的元素，要等窗口重新露出来才一起放。
 * 侧边栏的「探测中」每次探测都出现一下再消失，窗口在后台放一天能攒下几千个转圈图标。
 */
export function markHiddenWindow(doc: Document = document) {
  const sync = () => { doc.documentElement.toggleAttribute("data-hidden", doc.hidden); };
  sync();
  doc.addEventListener("visibilitychange", sync);
}
