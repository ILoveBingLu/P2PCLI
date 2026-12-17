// 组件库自带的几句文字（关闭按钮的读屏名）接到软件的翻译上；每次渲染重新取，跟着界面语言走
import { setUiLabels } from "@p2pcli/plugin-ui";
import { t } from "@/i18n";

setUiLabels(() => ({ close: t("关闭"), closeToast: t("关闭通知") }));
