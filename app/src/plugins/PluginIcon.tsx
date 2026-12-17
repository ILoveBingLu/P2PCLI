import { useState } from "react";
import { Puzzle } from "lucide-react";

/** 插件图标：没有或加载失败就用拼图图标 */
export function PluginIcon({ url, className }: { url: string | null | undefined; className?: string }) {
  const [failed, setFailed] = useState(false);
  if (!url || failed) return <Puzzle className={className} aria-hidden="true" />;
  return <img src={url} alt="" className={className} onError={() => setFailed(true)} />;
}
