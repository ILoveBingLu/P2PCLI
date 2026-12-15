import { useCallback, useEffect, useRef, useState, type MouseEvent } from "react";
import { Footer, Nav } from "../components/Nav";
import { T, useLang } from "../lib/lang";
import { REPO, cachedStarCount } from "../lib/github";

/** scripts/build-website-docs.mjs 从仓库 docs/ 生成的一篇文档 */
interface DocView {
  html: string;
  toc?: { id: string; text: string; level: number }[];
  source: string;
}
interface Doc {
  id: string;
  group: string;
  titleZh: string;
  titleEn: string;
  zh: DocView;
  en: DocView;
}

const GROUPS = [
  { id: "guide", zh: "使用与安装", en: "Guide" },
  { id: "ops", zh: "服务与自建", en: "Self-hosting" },
  { id: "dev", zh: "开发与协作", en: "Development" },
  { id: "releases", zh: "版本记录", en: "Releases" },
];

function docIdFromUrl(): string {
  return new URLSearchParams(location.search).get("doc") || "usage";
}

/** 更新日志挪到了单独的页面（/changelog），旧链接 ?doc=releases 跳过去 */
if (typeof location !== "undefined" && docIdFromUrl() === "releases") location.replace("/changelog");

export function Docs() {
  const [docs, setDocs] = useState<Doc[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [docId, setDocId] = useState("usage");
  const lang = useLang();
  const zh = lang === "zh-CN";
  const prose = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setDocId(docIdFromUrl());
    fetch("/docs-data.json")
      .then((r) => {
        if (!r.ok) throw new Error(String(r.status));
        return r.json() as Promise<Doc[]>;
      })
      .then(setDocs)
      .catch(() => setFailed(true));
    const onPop = () => setDocId(docIdFromUrl());
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const idx = docs ? Math.max(0, docs.findIndex((d) => d.id === docId)) : 0;
  const doc = docs?.[idx];
  const view = doc ? (zh ? doc.zh : doc.en) : null;
  const title = (d: Doc) => (zh ? d.titleZh : d.titleEn);

  const go = useCallback((id: string) => {
    let url = "?doc=" + encodeURIComponent(id);
    if (location.hash) url += location.hash;
    history.pushState({ doc: id }, "", url);
    setDocId(id);
    window.scrollTo({ top: 0, behavior: "instant" });
  }, []);

  // 标题、每篇的规范地址（搜索引擎不把它们当成同一页）
  useEffect(() => {
    if (!doc) return;
    document.title = title(doc) + " — P2PCLI";
    const canonical = document.getElementById("canonical");
    if (canonical) canonical.setAttribute("href", "https://www.p2pcli.cn/docs?doc=" + encodeURIComponent(doc.id));
  });

  // 正文里代码块的复制按钮：正文是生成好的 HTML，按钮在里面
  useEffect(() => {
    const root = prose.current;
    if (!root || !view) return;
    const label = zh ? "复制" : "Copy";
    const cleanups: (() => void)[] = [];
    root.querySelectorAll<HTMLButtonElement>(".doc-copy").forEach((btn) => {
      btn.textContent = label;
      const onClick = () => {
        const code = btn.parentElement?.querySelector("code")?.textContent ?? "";
        navigator.clipboard?.writeText(code).then(() => {
          btn.textContent = zh ? "已复制" : "Copied";
          setTimeout(() => (btn.textContent = label), 1500);
        }).catch(() => {});
      };
      btn.addEventListener("click", onClick);
      cleanups.push(() => btn.removeEventListener("click", onClick));
    });
    return () => cleanups.forEach((c) => c());
  }, [view, zh]);

  const jump = (id: string) => (e: MouseEvent) => {
    e.preventDefault();
    go(id);
  };
  const prev = docs && idx > 0 ? docs[idx - 1] : null;
  const next = docs && idx + 1 < docs.length ? docs[idx + 1] : null;
  const sourceHref = !view
    ? `https://github.com/${REPO}/tree/main/docs`
    : view.source === "docs/releases"
      ? `https://github.com/${REPO}/releases`
      : `https://github.com/${REPO}/blob/main/${view.source}`;

  return (
    <>
      <Nav page="docs" stars={typeof window === "undefined" ? null : cachedStarCount()} />
      <main className="wrap docs-shell">
        {/* 手机上的文档选择器 */}
        <div className="docs-mobile-bar">
          <label htmlFor="docs-select"><T zh="当前文档" en="Document" /></label>
          <select id="docs-select" value={doc?.id ?? docId} onChange={(e) => go(e.target.value)}>
            {docs?.map((d) => <option value={d.id} key={d.id}>{title(d)}</option>)}
          </select>
        </div>

        {/* 左边文档导航 */}
        <aside className="docs-side" aria-label="Documentation">
          {docs &&
            GROUPS.map((g) => {
              const items = docs.filter((d) => d.group === g.id);
              if (!items.length) return null;
              return (
                <div key={g.id}>
                  <div className="ds-group-title">{zh ? g.zh : g.en}</div>
                  <div className="ds-list">
                    {items.map((d) => (
                      <a className={"ds-link" + (d.id === doc?.id ? " is-active" : "")} href={d.id === "releases" ? "/changelog" : `?doc=${d.id}`} onClick={d.id === "releases" ? undefined : jump(d.id)} key={d.id}>
                        {title(d)}
                      </a>
                    ))}
                  </div>
                </div>
              );
            })}
        </aside>

        {/* 中间正文 */}
        <article className="docs-main">
          {failed ? (
            <div className="docs-prose">
              <p><T zh="文档没加载出来，刷新一下试试。" en="The docs didn't load. Try refreshing." /></p>
            </div>
          ) : (
            <div className="docs-prose" ref={prose} dangerouslySetInnerHTML={{ __html: view?.html ?? "" }} />
          )}
          <div className="docs-foot">
            <div className="docs-pager">
              {prev ? (
                <a className="pager-card" href={`?doc=${prev.id}`} onClick={jump(prev.id)}>
                  <small><T zh="上一篇" en="Previous" /></small>
                  <strong>← {title(prev)}</strong>
                </a>
              ) : <div />}
              {next ? (
                <a className="pager-card is-next" href={`?doc=${next.id}`} onClick={jump(next.id)}>
                  <small><T zh="下一篇" en="Next" /></small>
                  <strong>{title(next)} →</strong>
                </a>
              ) : <div />}
            </div>
            <a className="docs-src" href={sourceHref} target="_blank" rel="noopener">
              <T zh="在 GitHub 上查看原文" en="View source on GitHub" />
            </a>
          </div>
        </article>

        {/* 右边本页目录 */}
        <aside className="docs-toc" aria-label="On this page">
          {view?.toc && view.toc.length > 0 && (
            <>
              <div className="toc-title">{zh ? "本页目录" : "ON THIS PAGE"}</div>
              <div className="toc-list">
                {view.toc.map((h) => (
                  <a className={"toc-link" + (h.level === 3 ? " is-sub" : "")} href={`#${h.id}`} key={h.id} dangerouslySetInnerHTML={{ __html: h.text }} />
                ))}
              </div>
            </>
          )}
        </aside>
      </main>
      <Footer page="docs" />
    </>
  );
}
