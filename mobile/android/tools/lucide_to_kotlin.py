#!/usr/bin/env python3
"""把桌面端用的 lucide 图标（node_modules/lucide-react）转成 Compose 的 ImageVector：
python3 mobile/android/tools/lucide_to_kotlin.py  （在仓库根目录跑，要先 pnpm install）
要加图标就在 NAMES 里加一行，再跑一遍。"""
import re

NAMES = {
    "ChevronRight": "chevron-right", "ChevronLeft": "chevron-left", "Plus": "plus", "RefreshCw": "refresh-cw",
    "ScanLine": "scan-line", "SquareTerminal": "square-terminal", "X": "x", "Ellipsis": "ellipsis",
    "EllipsisVertical": "ellipsis-vertical", "FileUp": "file-up", "Trash2": "trash", "Unplug": "unplug",
    "SendHorizontal": "send-horizontal", "Keyboard": "keyboard", "TriangleAlert": "triangle-alert",
    "LoaderCircle": "loader-circle", "SquareArrowOutUpRight": "square-arrow-out-up-right", "KeyRound": "key-round",
    "LockKeyhole": "lock-keyhole", "ArrowUp": "arrow-up", "ArrowDown": "arrow-down", "Bot": "bot", "Plug": "plug",
    "Settings": "settings", "Copy": "copy", "Check": "check", "Info": "info",
    "ArrowLeft": "arrow-left", "ArrowRight": "arrow-right", "ArrowBigUp": "arrow-big-up", "ClipboardPaste": "clipboard-paste", "PanelLeftClose": "panel-left-close", "PanelLeftOpen": "panel-left-open", "MousePointerClick": "mouse-pointer-click",
    "Folder": "folder", "FolderOpen": "folder-open", "House": "house", "CornerDownLeft": "corner-down-left", "Play": "play", "Image": "image",
    "Monitor": "monitor", "MousePointer2": "mouse-pointer-2", "Pointer": "pointer", "Delete": "delete", "KeyboardOff": "keyboard-off",
    "CirclePause": "circle-pause",
    # 远程画面的工具栏、“操作”面板、浮动鼠标键
    "LayoutGrid": "layout-grid", "SlidersHorizontal": "sliders-horizontal", "LogOut": "log-out", "RotateCwSquare": "rotate-cw-square",
    "Volume2": "volume-2", "VolumeX": "volume-x", "Eye": "eye", "PictureInPicture2": "picture-in-picture-2",
    "MouseLeft": "mouse-left", "MouseRight": "mouse-right", "ChevronsUpDown": "chevrons-up-down", "Undo2": "undo-2",
    "SquareDashedText": "square-dashed-text", "ArrowLeftRight": "arrow-left-right", "Lock": "lock", "Activity": "activity",
    "Gamepad2": "gamepad-2", "PanelBottomClose": "panel-bottom-close",
    # AI 的模型、思考强度、权限；会话改名
    "Box": "box", "Brain": "brain", "ShieldCheck": "shield-check", "Pencil": "pencil",
    # 设置里的“权限”页：相机、通知、电池、存储
    "Camera": "camera", "Bell": "bell", "BatteryCharging": "battery-charging", "HardDrive": "hard-drive",
    # 关于页：官网、使用说明、更新日志、反馈问题、版本发布（GitHub 项目用 drawable 里的官方 mark）
    "Globe": "globe", "BookOpen": "book-open", "ScrollText": "scroll-text", "Bug": "bug", "Package": "package",
    # 分享会话
    "Share2": "share-2",
}
OUT = "mobile/android/app/src/main/java/io/github/ilovebinglu/p2pcli/ui/Lucide.kt"


def num(a, k):
    return float(a.get(k, 0))


def spread_arc_flags(d):
    """弧线的两个标志位 lucide 有时挤着写（a4 4 0 01-3-4），安卓的解析器认不出，拆开写成 0 1 -3 -4"""
    out, i, cmd, argn, squeezed = [], 0, "", 0, False
    num_re = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")
    while i < len(d):
        c = d[i]
        if c.isalpha():
            cmd, argn = c, 0
            out.append(c)
            i += 1
        elif c in " ,\t\n":
            i += 1
        elif cmd in "aA" and argn % 7 in (3, 4):
            out.append(c)
            if i + 1 < len(d) and (d[i + 1].isdigit() or d[i + 1] == "."):
                squeezed = True
            argn += 1
            i += 1
        else:
            m = num_re.match(d, i)
            out.append(m.group(0))
            argn += 1
            i = m.end()
    if not squeezed:
        return d
    # 字母后面直接跟数，其余用空格隔开
    text = ""
    for tok in out:
        text += tok if (not text or text[-1].isalpha() or tok.isalpha()) else " " + tok
    return text


def to_path(tag, a):
    """lucide 的 rect、circle 这些都换成 path"""
    if tag == "path":
        return spread_arc_flags(a["d"])
    if tag in ("circle", "ellipse"):
        cx, cy = num(a, "cx"), num(a, "cy")
        rx = float(a.get("r", a.get("rx", 0)))
        ry = float(a.get("r", a.get("ry", 0)))
        return f"M{cx - rx},{cy}a{rx},{ry} 0 1,0 {2 * rx},0a{rx},{ry} 0 1,0 {-2 * rx},0"
    if tag == "line":
        return f"M{a['x1']},{a['y1']}L{a['x2']},{a['y2']}"
    if tag in ("polyline", "polygon"):
        # 点有的写成“x,y x,y”，有的只用空格隔开（“3.29 7 12 12”）：先拆成数，再两两配对
        nums = re.findall(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?", a["points"])
        pairs = [f"{nums[i]},{nums[i + 1]}" for i in range(0, len(nums) - 1, 2)]
        return "M" + " L".join(pairs) + ("Z" if tag == "polygon" else "")
    if tag == "rect":
        x, y, w, h = num(a, "x"), num(a, "y"), num(a, "width"), num(a, "height")
        rx = float(a.get("rx", a.get("ry", 0)))
        ry = float(a.get("ry", rx))
        if rx == 0:
            return f"M{x},{y}h{w}v{h}h{-w}Z"
        return (f"M{x + rx},{y}h{w - 2 * rx}a{rx},{ry} 0 0 1 {rx},{ry}v{h - 2 * ry}a{rx},{ry} 0 0 1 {-rx},{ry}"
                f"h{-(w - 2 * rx)}a{rx},{ry} 0 0 1 {-rx},{-ry}v{-(h - 2 * ry)}a{rx},{ry} 0 0 1 {rx},{-ry}Z")
    raise ValueError(tag)


lines = []
for kname, name in NAMES.items():
    src = open(f"node_modules/lucide-react/dist/esm/icons/{name}.mjs").read()
    node = src[src.index("node: ["):src.index("};", src.index("node: ["))]
    paths = []
    # 元素有的写一行，有的（路径长的）拆成好几行：空白都要认
    for m in re.finditer(r'\[\s*"(\w+)",\s*\{([^}]*)\}\s*\]', node):
        attrs = dict(re.findall(r'(\w+): "([^"]*)"', m.group(2)))
        attrs.pop("key", None)
        paths.append(to_path(m.group(1), attrs))
    expected = len(re.findall(r'\[\s*"(?:path|circle|ellipse|line|polyline|polygon|rect)"', node))
    if len(paths) != expected:
        raise SystemExit(f"{name}：源文件里有 {expected} 个图形，只认出 {len(paths)} 个")
    args = ", ".join(f'"{p}"' for p in paths)
    lines.append(f'    val {kname}: ImageVector by lazy {{ icon("{name}", {args}) }}')

open(OUT, "w").write('''package io.github.ilovebinglu.p2pcli.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.unit.dp

/**
 * 和桌面端同一套图标：lucide（ISC 许可），路径由 mobile/android/tools/lucide_to_kotlin.py 从 lucide-react 生成，别手改。
 * 线宽 2、圆头圆角，颜色由 Icon 的 tint 决定。
 */
object Lucide {
    private fun icon(name: String, vararg paths: String): ImageVector {
        val b = ImageVector.Builder(name = name, defaultWidth = 24.dp, defaultHeight = 24.dp, viewportWidth = 24f, viewportHeight = 24f)
        for (d in paths) {
            b.addPath(
                pathData = PathParser().parsePathString(d).toNodes(),
                fill = null,
                stroke = SolidColor(Color.Black),
                strokeLineWidth = 2f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            )
        }
        return b.build()
    }

''' + "\n".join(lines) + "\n}\n")
print(f"{len(lines)} 个图标 → {OUT}")
