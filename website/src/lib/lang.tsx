import { useEffect, useState, type ReactNode } from "react";

/**
 * 中英文：页面里两种文字都写上（预渲染出来的 HTML 搜索引擎两种都看得到），
 * 用 html 的 lang 属性配合 home.css 里的 .zh / .en 规则只显示一种。切换语言不用重新渲染。
 */
export function T({ zh, en }: { zh: ReactNode; en: ReactNode }) {
  return (
    <>
      <span className="zh">{zh}</span>
      <span className="en">{en}</span>
    </>
  );
}

export type Lang = "zh-CN" | "en";

export function currentLang(): Lang {
  if (typeof document === "undefined") return "zh-CN";
  return document.documentElement.lang.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

export function isZh(): boolean {
  return currentLang() === "zh-CN";
}

const listeners = new Set<(lang: Lang) => void>();

export function setLang(lang: Lang) {
  document.documentElement.lang = lang;
  try {
    localStorage.setItem("p2pcli-lang", lang);
  } catch {
    /* 隐私模式存不了就算了 */
  }
  listeners.forEach((fn) => fn(lang));
}

export function toggleLang() {
  setLang(isZh() ? "en" : "zh-CN");
}

/** 要按语言换的不是文字节点（标题、属性、动画里的字）时用；预渲染时当中文 */
export function useLang(): Lang {
  const [lang, set] = useState<Lang>("zh-CN");
  useEffect(() => {
    set(currentLang());
    listeners.add(set);
    return () => {
      listeners.delete(set);
    };
  }, []);
  return lang;
}
