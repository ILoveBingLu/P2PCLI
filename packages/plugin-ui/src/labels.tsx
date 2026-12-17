import { createContext, useContext, type ReactNode } from "react";

// 组件自带的几句文字（关闭按钮的读屏名等）。默认中文，可整体换成英文或接到自己的翻译。
export interface UiLabels {
  /** 对话框右上角关闭按钮 */
  close: string;
  /** 通知上的关闭按钮 */
  closeToast: string;
}

export const zhUiLabels: UiLabels = { close: "关闭", closeToast: "关闭通知" };
export const enUiLabels: UiLabels = { close: "Close", closeToast: "Dismiss notification" };

type LabelSource = Partial<UiLabels> | (() => Partial<UiLabels>);

let global: LabelSource = zhUiLabels;

/** 全局设置文字。传函数时每次渲染都会重新取，切换语言后下次渲染就生效 */
export function setUiLabels(labels: LabelSource) {
  global = labels;
}

function resolve(source: LabelSource | undefined): Partial<UiLabels> {
  if (!source) return {};
  return typeof source === "function" ? source() : source;
}

const LabelsContext = createContext<LabelSource | undefined>(undefined);

/** 只对这棵子树换文字，优先于 setUiLabels */
export function UiLabelsProvider({ labels, children }: { labels: LabelSource; children: ReactNode }) {
  return <LabelsContext.Provider value={labels}>{children}</LabelsContext.Provider>;
}

/** 返回一个取文字的函数：在渲染回调里调用，拿到的总是当时的文字 */
export function useUiLabelsGetter(): () => UiLabels {
  const local = useContext(LabelsContext);
  return () => ({ ...zhUiLabels, ...resolve(global), ...resolve(local) });
}

export function useUiLabels(): UiLabels {
  return useUiLabelsGetter()();
}
