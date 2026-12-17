# @p2pcli/plugin-ui

P2PCLI 的界面组件和主题。软件本身就用这一份，插件用它就和软件长得一样。

基于 HeroUI v3 + Tailwind 4 + lucide-react，这些由插件自己装（peerDependencies）。

## 用组件

```tsx
import { Button, Card, Dialog, DialogContent, toast, Toaster, cn } from "@p2pcli/plugin-ui";

export function App() {
  return (
    <Card>
      <Button onPress={() => toast.success("好了")}>试一下</Button>
      <Toaster />
    </Card>
  );
}
```

全部组件：`AlertDialog*`、`Alert*`、`Badge`、`Button`、`Card*`、`Dialog*`、`Empty*`、`Field*`、`Input`、`Separator`、`toast` / `Toaster`、`Tooltip` / `TooltipTrigger`，还有拼类名的 `cn`。

## 引样式

在入口文件里引一次，不用再自己引 tailwindcss 和 HeroUI：

```ts
import "@p2pcli/plugin-ui/styles.css";
```

深色看 `<html>` 上有没有 `.dark` 类，和软件一样。

## 组件自带的文字

关闭按钮的读屏名等几句文字默认中文。换成英文或接自己的翻译：

```ts
import { setUiLabels, enUiLabels } from "@p2pcli/plugin-ui";

setUiLabels(enUiLabels);
// 或者每次渲染时取：setUiLabels(() => ({ close: t("关闭"), closeToast: t("关闭通知") }));
```

只想改一块界面里的，用 `<UiLabelsProvider labels={...}>` 包起来。
