package io.github.ilovebinglu.p2pcli.ui

import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.tr
import android.content.ClipboardManager
import android.content.Context
import android.net.Uri
import android.view.KeyEvent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.limitedDevice
import io.github.ilovebinglu.p2pcli.terminal.RemoteTerminal
import io.github.ilovebinglu.p2pcli.terminal.TerminalCanvasView
import kotlinx.coroutines.delay
import uniffi.p2pcli_mobile.AgentState
import uniffi.p2pcli_mobile.PathKind
import uniffi.p2pcli_mobile.shellQuote

@Composable
fun TerminalScreen(core: Core, key: Int) {
    val terms by core.terms.collectAsStateWithLifecycle()
    val sessionsMap by core.sessions.collectAsStateWithLifecycle()
    val overview by core.overview.collectAsStateWithLifecycle()
    val conns by core.conns.collectAsStateWithLifecycle()
    val term = terms.firstOrNull { it.key == key } ?: return
    val context = LocalContext.current
    val list = sessionsMap[term.endpointId]?.list.orEmpty()
    val agent = if (term.state == RemoteTerminal.State.OPEN) list.firstOrNull { it.id == term.sessionId }?.agent else null
    val title = term.sessionId?.let { sessionTitles(list)[it] } ?: t("新终端")
    // 只靠分享连上的：传文件、启动 AI、选目录、新建终端都不显示
    val limited = limitedDevice(conns, overview, term.endpointId)
    fun deviceName(endpointId: String) = overview?.devices?.firstOrNull { it.endpointId == endpointId }?.let { it.remark ?: it.name }
        ?: conns[endpointId]?.name ?: ""
    var ctrl by remember { mutableStateOf(false) }
    var alt by remember { mutableStateOf(false) }
    var composing by remember { mutableStateOf(false) }
    var draft by remember { mutableStateOf("") }
    var panel by remember { mutableStateOf<String?>(null) }
    var uploading by remember { mutableStateOf(false) }

    // 输入框的“+”：选好的照片、文件传到对方电脑，传完把它们在对方电脑上的路径填进输入框（带空格的加引号）
    val upload: (List<Uri>) -> Unit = { uris ->
        if (uris.isNotEmpty() && !uploading) {
            uploading = true
            val platform = conns[term.endpointId]?.platform ?: overview?.devices?.firstOrNull { it.endpointId == term.endpointId }?.platform ?: ""
            core.uploadFiles(
                term.endpointId, uris,
                onDone = { paths ->
                    uploading = false
                    if (paths.isNotEmpty()) {
                        val gap = if (draft.isEmpty() || draft.endsWith(" ") || draft.endsWith("\n")) "" else " "
                        draft = draft + gap + paths.joinToString(" ") { shellQuote(it, platform) } + " "
                    }
                },
                onError = { e ->
                    uploading = false
                    core.notices.tryEmit(t("上传失败：{{error}}", "error" to e))
                },
            )
        }
    }
    val pickMedia = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia()) { upload(it) }
    val pickFiles = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { upload(it) }

    // AI 状态隔几秒刷新一次
    LaunchedEffect(term.endpointId) {
        while (true) {
            core.loadSessions(term.endpointId)
            delay(3000)
        }
    }

    val modifiers = remember {
        object : TerminalCanvasView.Modifiers {
            override fun takeCtrl(): Boolean = ctrl.also { ctrl = false }
            override fun takeAlt(): Boolean = alt.also { alt = false }
        }
    }
    val view = remember { TerminalCanvasView(context, modifiers) }
    var selecting by remember { mutableStateOf(false) }
    view.onSelectionChanged = { selecting = it }
    val copy: () -> Unit = {
        val text = view.selectedText()
        if (text != null) {
            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(android.content.ClipData.newPlainText("terminal", text))
            core.notices.tryEmit(t("已复制"))
        }
        view.clearSelection()
    }
    val paste: () -> Unit = {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        cm.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()?.takeIf { it.isNotEmpty() }?.let { term.paste(it) }
    }
    val live = term.state == RemoteTerminal.State.OPEN
    val path = conns[term.endpointId]?.path

    // 整页用页面底色（安全区透出的也是它），只有终端那一块是终端的颜色
    Column(Modifier.fillMaxSize().background(Hero.Background).imePadding()) {
        Column(Modifier.background(Hero.Background).statusBarsPadding()) {
            NavBar(
                title = {
                    // 和列表里一样：跑着 AI 显示它的图标，普通终端显示终端图标
                    val icon = list.firstOrNull { it.id == term.sessionId }?.agent
                    if (icon != null) AgentIcon(icon.kind, 16.dp) else Icon(Lucide.SquareTerminal, null, Modifier.size(15.dp), tint = Hero.Foreground)
                    NavTitle(title)
                },
                subtitle = {
                    Dot(if (!live) Hero.Danger else if (path?.kind == PathKind.RELAY) Hero.Warning else Hero.Success)
                    SubText(deviceName(term.endpointId), size = 12.5.sp)
                    agent?.let { AgentStateLabel(it) }
                },
                onBack = { core.back() },
                actions = {
                    // 宽屏：收起、展开左边的列表（和桌面的侧边栏一样）
                    if (core.wide) {
                        val hidden by core.sidebarHidden.collectAsStateWithLifecycle()
                        HeroIconButton(if (hidden) Lucide.PanelLeftOpen else Lucide.PanelLeftClose, if (hidden) t("展开侧边栏") else t("收起侧边栏"),
                            { core.sidebarHidden.value = !hidden })
                    }
                    // 开着几个终端：点开切换
                    Box(
                        Modifier.size(44.dp).clip(RoundedCornerShape(14.dp)).clickable { panel = "switch" },
                        contentAlignment = Alignment.Center,
                    ) {
                        Box(
                            Modifier.widthIn(min = 22.dp).height(22.dp).border(1.8.dp, Hero.Foreground, RoundedCornerShape(7.dp)).padding(horizontal = 5.dp),
                            contentAlignment = Alignment.Center,
                        ) { Text("${terms.size}", color = Hero.Foreground, fontSize = 12.sp, fontWeight = FontWeight.Bold) }
                    }
                    HeroIconButton(Lucide.Ellipsis, t("更多"), { panel = "more" })
                },
            )
        }

        Box(Modifier.weight(1f).fillMaxWidth().background(Hero.Terminal)) {
            AndroidView(
                factory = { view },
                update = { it.terminal = term },
                modifier = Modifier.fillMaxSize().padding(start = 6.dp, end = 2.dp, top = 4.dp),
            )
            if (selecting) {
                Row(
                    Modifier.align(Alignment.TopCenter).padding(top = 10.dp).clip(RoundedCornerShape(14.dp)).background(Hero.Surface)
                        .padding(4.dp),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    HeroButton(t("复制"), { copy() }, icon = Lucide.Copy, height = 40.dp)
                    HeroButton(t("取消"), { view.clearSelection() }, kind = ButtonKind.Ghost, height = 40.dp)
                }
            }
            when (term.state) {
                RemoteTerminal.State.OPENING -> Row(
                    Modifier.align(Alignment.Center),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Spinner(18.dp)
                    Text(t("正在打开终端…"), color = Hero.Muted, fontSize = 14.sp)
                }
                RemoteTerminal.State.CLOSED -> Box(
                    Modifier.fillMaxSize().background(Hero.Terminal.copy(alpha = 0.82f)).padding(20.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Column(
                        Modifier.widthIn(max = 340.dp).clip(RoundedCornerShape(20.dp)).background(Hero.Surface).padding(20.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text(if (term.exited) t("这个终端已经结束") else t("连接已断开"), color = Hero.Foreground, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
                        term.note?.let { Text(it, color = Hero.Foreground, fontSize = 13.5.sp) }
                        // 对方取消了分享：再连也连不上，不给“重新连接”
                        val unshared = term.note?.contains(t("对方取消了会话分享")) == true
                        if (!unshared) Text(t("会话还在对方电脑上运行的话，重新连上就能接着用。"), color = Hero.Muted, fontSize = 13.5.sp)
                        // 分享来的会话结束了就没有了，不能新建
                        if (!unshared && (!term.exited || !limited)) HeroButton(if (term.exited) t("新建终端") else t("重新连接"), { core.reopen(term) }, Modifier.fillMaxWidth())
                        HeroButton(t("关闭"), { core.closeTerminal(term.key) }, Modifier.fillMaxWidth(), kind = ButtonKind.Ghost)
                    }
                }
                else -> {}
            }
        }

        // AI 等你确认：选项直接点，不用到终端里按方向键
        val approval = agent?.approval
        if (agent != null && agent.state == AgentState.WAITING && approval != null) {
            Box(Modifier.background(Hero.Background).topLine().padding(start = 8.dp, end = 8.dp, top = 8.dp)) {
                Column(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Hero.Surface).heightIn(max = 340.dp)
                        .verticalScroll(rememberScrollState()).padding(10.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(t("{{name}} · 等待确认", "name" to agent.name), color = Hero.Muted, fontSize = 12.sp, modifier = Modifier.padding(horizontal = 4.dp))
                    Text(approval.context, color = Hero.Foreground, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp))
                    approval.options.forEach { opt ->
                        Row(
                            Modifier.fillMaxWidth().heightIn(min = 46.dp).clip(RoundedCornerShape(10.dp))
                                .clickable { core.chooseOption(term, approval.id, opt.id) }.padding(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(9.dp),
                        ) {
                            Box(Modifier.size(22.dp).clip(RoundedCornerShape(7.dp)).background(Hero.SurfaceSecondary), contentAlignment = Alignment.Center) {
                                Text("${opt.id + 1u}", color = Hero.Foreground, fontSize = 12.sp)
                            }
                            Text(opt.label, color = Hero.Foreground, fontSize = 14.sp, modifier = Modifier.weight(1f))
                            Icon(Lucide.SquareArrowOutUpRight, null, Modifier.size(15.dp), tint = Hero.Muted)
                        }
                    }
                }
            }
        }

        if (composing && live) {
            val send = {
                if (draft.isNotEmpty()) {
                    term.paste(draft)
                    view.postDelayed({ term.send("\r") }, 80)
                    draft = ""
                }
            }
            Row(
                Modifier.fillMaxWidth().background(Hero.Background).topLine().padding(start = 8.dp, end = 8.dp, top = 8.dp),
                verticalAlignment = Alignment.Bottom,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // 一行排下：左边“+”（上传文件），中间输入框（AI 的模型、思考强度、权限合成框里右下角一个小按钮），右边发送
                if (!limited) Box(
                    Modifier.size(46.dp).clip(RoundedCornerShape(23.dp)).background(Hero.Surface)
                        .clickable(enabled = !uploading, onClickLabel = t("上传文件")) { panel = "upload" },
                    contentAlignment = Alignment.Center,
                ) {
                    if (uploading) Spinner(16.dp, Hero.Accent) else Icon(Lucide.Plus, t("上传文件"), Modifier.size(19.dp), tint = Hero.Foreground)
                }
                Row(
                    Modifier.weight(1f).clip(RoundedCornerShape(23.dp)).background(Hero.Surface),
                    verticalAlignment = Alignment.Bottom,
                ) {
                    HeroTextField(
                        draft, { draft = it }, agent?.let { t("发给 {{name}}", "name" to it.name) } ?: t("输入命令，发送后自动回车"),
                        modifier = Modifier.weight(1f), imeAction = ImeAction.Send, onImeAction = send,
                        singleLine = false, radius = 23.dp, background = Hero.Surface,
                    )
                    // 文字变多行时按钮留在右下角，文字不会压到它底下
                    val controls = agent?.controls.orEmpty()
                    if (agent != null && controls.isNotEmpty()) {
                        AgentControlsButton(core, term, agent.kind, agent.name, controls, Modifier.padding(end = 8.dp, bottom = 8.dp))
                    }
                }
                Box(
                    Modifier.size(44.dp).clip(RoundedCornerShape(22.dp)).background(if (draft.isNotEmpty()) Hero.Accent else Hero.Default)
                        .clickable(enabled = draft.isNotEmpty(), onClick = send),
                    contentAlignment = Alignment.Center,
                ) { Icon(Lucide.SendHorizontal, t("发送"), Modifier.size(20.dp), tint = Color.White) }
            }
        }

        if (live) {
            if (!limited) AgentBar(core, term, list.firstOrNull { it.id == term.sessionId }) { panel = "dir" }
            KeyBar(
                ctrl = ctrl, composing = composing,
                onCtrl = { ctrl = !ctrl }, onCompose = { composing = !composing },
                onBytes = { term.send(it) },
                onKey = { view.sendKeyCode(it, 0) },
                onPaste = paste,
                onMore = { panel = "keys" },
            )
        } else {
            Spacer(Modifier.navigationBarsPadding())
        }
    }

    when (panel) {
        "keys" -> HeroSheet(onDismiss = { panel = null }, title = t("更多按键")) {
            // 按一下就发，面板跟着关上，回到终端
            val send = { bytes: String -> panel = null; term.send(bytes) }
            val keys = listOf(
                "⇧Tab" to "\u001b[Z", "^C" to "\u0003", "^D" to "\u0004", "^Z" to "\u001a",
                "^L" to "\u000c", "^R" to "\u0012", "|" to "|", "~" to "~", "/" to "/", "-" to "-",
            )
            keys.chunked(5).forEach { row ->
                Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    row.forEach { (label, bytes) ->
                        Key(label, Modifier.weight(1f).height(46.dp)) { send(bytes) }
                    }
                }
            }
            Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Key("Alt", Modifier.weight(1f).height(46.dp), active = alt) { alt = !alt; panel = null }
                // 终端里的撤销：bash、zsh、Claude Code 的输入框都是 Ctrl+_
                Key(t("撤销"), Modifier.weight(1f).height(46.dp)) { send("\u001f") }
                Key(t("复制"), Modifier.weight(1f).height(46.dp)) { panel = null; copy() }
            }
            if (!view.hasSelection) {
                Text(t("要复制先长按终端里的文字，再拖动选择范围。"), color = Hero.Muted, fontSize = 12.5.sp, modifier = Modifier.padding(top = 4.dp))
            }
        }
        "switch" -> HeroSheet(onDismiss = { panel = null }, title = t("开着的终端")) {
            terms.forEach { other ->
                val l = sessionsMap[other.endpointId]?.list.orEmpty()
                val a = l.firstOrNull { it.id == other.sessionId }?.agent?.takeIf { other.state == RemoteTerminal.State.OPEN }
                Row(
                    Modifier.fillMaxWidth().padding(vertical = 2.dp).clip(RoundedCornerShape(16.dp))
                        .background(if (other.key == key) Hero.AccentSoft.copy(alpha = 0.12f) else Color.Transparent)
                        .clickable { panel = null; core.openTerminal(other.endpointId, other.sessionId) }
                        .padding(start = 10.dp, top = 10.dp, bottom = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Tile(dimmed = other.state == RemoteTerminal.State.CLOSED) {
                        if (a != null) AgentIcon(a.kind) else Icon(Lucide.SquareTerminal, null, Modifier.size(20.dp), tint = Hero.Foreground)
                    }
                    Column(Modifier.weight(1f)) {
                        RowTitle(other.sessionId?.let { sessionTitles(l)[it] } ?: t("新终端"))
                        SubText(deviceName(other.endpointId) + if (other.state == RemoteTerminal.State.CLOSED) " · " + t("已断开") else "")
                    }
                    a?.let { AgentStateLabel(it) }
                    HeroIconButton(Lucide.X, t("关闭"), { if (terms.size == 1) panel = null; core.closeTerminal(other.key) }, tint = Hero.Muted)
                }
            }
            Spacer(Modifier.height(8.dp))
            if (!limited) SheetAction(Lucide.Plus, t("在 {{name}} 上新建终端", "name" to deviceName(term.endpointId)), { panel = null; core.openTerminal(term.endpointId, null) })
        }
        "rename" -> term.sessionId?.let { id ->
            RemarkSheet(core, term.endpointId, id, list.firstOrNull { it.id == id }?.remark) { panel = null }
        }
        "share" -> term.sessionId?.let { id -> SessionShareSheet(core, term.endpointId, id) { panel = null } }
        "dir" -> DirPickerSheet(core, term, list.firstOrNull { it.id == term.sessionId }) { panel = null }
        "upload" -> HeroSheet(onDismiss = { panel = null }, title = t("上传文件")) {
            SheetAction(Lucide.Image, t("照片"), {
                panel = null
                pickMedia.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
            })
            SheetAction(Lucide.Folder, t("文件"), { panel = null; pickFiles.launch(arrayOf("*/*")) })
            Text(t("传到 {{name}} 上，传完把路径填进输入框", "name" to deviceName(term.endpointId)), color = Hero.Muted, fontSize = 12.5.sp,
                modifier = Modifier.padding(start = 10.dp, end = 10.dp, top = 6.dp))
        }
        "more" -> HeroSheet(onDismiss = { panel = null }, title = title) {
            if (!limited) SheetAction(Lucide.Plus, t("新建终端"), { panel = null; core.openTerminal(term.endpointId, null) })
            if (term.sessionId != null) SheetAction(Lucide.Pencil, t("重命名"), { panel = "rename" })
            // 只有自己开的会话能分享；会话列表还没读到时先不显示
            val session = list.firstOrNull { it.id == term.sessionId }
            if (session != null && session.sharedBy == null && !limited) ShareAction(core, term.endpointId) { panel = "share" }
            SheetAction(Lucide.X, t("关闭这个终端"), { panel = null; core.closeTerminal(term.key) }, description = t("会话在对方电脑上接着运行，之后还能打开"))
        }
    }
}

/**
 * 终端下面一排最常用的键，一屏放得下，不用左右滑；不常用的在“⋯”里。
 * 按的时候不抢终端的焦点，软键盘不会收起
 */
@Composable
private fun KeyBar(
    ctrl: Boolean,
    composing: Boolean,
    onCtrl: () -> Unit,
    onCompose: () -> Unit,
    onBytes: (String) -> Unit,
    onKey: (Int) -> Unit,
    onPaste: () -> Unit,
    onMore: () -> Unit,
) {
    Row(
        // 先让开手势条，按键条的底色不画进安全区；放了 11 个键，窄屏上也要排得下
        Modifier.fillMaxWidth().navigationBarsPadding().background(Hero.Background).padding(horizontal = 4.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        val m = Modifier.weight(1f).height(40.dp)
        Key(t("输入栏"), m, active = composing, icon = Lucide.Keyboard, onClick = onCompose)
        Key("Esc", m) { onBytes("\u001b") }
        Key("Tab", m) { onBytes("\t") }
        Key("Ctrl", m, active = ctrl, onClick = onCtrl)
        Key("↑", m, icon = Lucide.ArrowUp) { onKey(KeyEvent.KEYCODE_DPAD_UP) }
        Key("↓", m, icon = Lucide.ArrowDown) { onKey(KeyEvent.KEYCODE_DPAD_DOWN) }
        Key("←", m, icon = Lucide.ArrowLeft) { onKey(KeyEvent.KEYCODE_DPAD_LEFT) }
        Key("→", m, icon = Lucide.ArrowRight) { onKey(KeyEvent.KEYCODE_DPAD_RIGHT) }
        Key(t("粘贴"), m, icon = Lucide.ClipboardPaste, onClick = onPaste)
        // 回车放右手边，和键盘上的位置一样
        Key(t("回车"), m, icon = Lucide.CornerDownLeft) { onBytes("\r") }
        Key(t("更多按键"), m, icon = Lucide.Ellipsis, onClick = onMore)
    }
}

/** 一个键：有图标画图标（读屏念 label），没有就写 label */
@Composable
private fun Key(
    label: String,
    modifier: Modifier,
    active: Boolean = false,
    icon: androidx.compose.ui.graphics.vector.ImageVector? = null,
    onClick: () -> Unit,
) {
    // 不要涟漪、不抢焦点：按下时只换底色
    val source = remember { MutableInteractionSource() }
    val color = if (active) Hero.Accent else Hero.Foreground
    Box(
        modifier.clip(RoundedCornerShape(10.dp))
            .background(if (active) Hero.AccentSoft.copy(alpha = 0.22f) else Hero.Tile)
            .clickable(interactionSource = source, indication = null, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (icon != null) Icon(icon, label, Modifier.size(18.dp), tint = color)
        else Text(label, color = color, fontFamily = Hero.Mono, fontSize = 12.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Clip)
    }
}
