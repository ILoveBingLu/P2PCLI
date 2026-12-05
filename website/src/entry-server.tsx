// 构建时在 Node 里把首页渲染成 HTML（website/build.mjs 调），搜索引擎不跑脚本也能看到全部文字
import { renderToString } from "react-dom/server";
import { Home } from "./home/Home";

export function renderHome(): string {
  return renderToString(<Home />);
}
