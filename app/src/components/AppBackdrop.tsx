// 主窗口最底下的一层背景图案。挂上 html[data-app-backdrop] 以后，标题栏、侧边栏、
// 欢迎页、设置页的底色变透明，图案从下面透出来；终端区域仍是实色（见 styles.css）。
import { useEffect, type CSSProperties } from "react";
import { useBackdrop, useBackdropImage } from "@/lib/backdrop";

export function AppBackdrop() {
  const { kind, opacity, blur } = useBackdrop();
  const image = useBackdropImage();
  // 选了图片但图片还没读出来（或被清掉了），先不铺，免得底色透明后一片空
  const active = kind !== "none" && (kind !== "image" || !!image);

  useEffect(() => {
    const root = document.documentElement;
    if (active) root.dataset.appBackdrop = kind;
    else delete root.dataset.appBackdrop;
    return () => { delete root.dataset.appBackdrop; };
  }, [active, kind]);

  if (!active) return null;
  const style: CSSProperties = { opacity: opacity / 100 };
  if (kind === "image") {
    style.backgroundImage = `url("${image}")`;
    if (blur > 0) {
      style.filter = `blur(${blur}px)`;
      // 模糊会把边缘糊成透明，往外多铺一圈
      style.inset = -blur * 2;
    }
  }
  return <div className="app-backdrop backdrop-art" data-kind={kind} style={style} aria-hidden="true" />;
}
