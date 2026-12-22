package io.github.ilovebinglu.p2pcli.ui

import androidx.compose.runtime.SideEffect
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.AnimatedVisibility
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.tr
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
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
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.ilovebinglu.p2pcli.CONNECTING_SHARE
import io.github.ilovebinglu.p2pcli.ConnectPrompt
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.MainTab
import io.github.ilovebinglu.p2pcli.R
import io.github.ilovebinglu.p2pcli.Screen
import io.github.ilovebinglu.p2pcli.StartState
import uniffi.p2pcli_mobile.isShareLink

@Composable
fun Root(core: Core) {
    val start by core.start.collectAsStateWithLifecycle()
    val stack by core.stack.collectAsStateWithLifecycle()
    val activeTab by core.tab.collectAsStateWithLifecycle()
    val prompt by core.prompt.collectAsStateWithLifecycle()
    val fileRequest by core.fileRequest.collectAsStateWithLifecycle()
    val remoteScreen by core.screen.collectAsStateWithLifecycle()
    val connecting by core.connecting.collectAsStateWithLifecycle()
    val incomingShare by core.incomingShare.collectAsStateWithLifecycle()
    val toasts = remember { SnackbarHostState() }
    LaunchedEffect(core) { core.notices.collect { toasts.showSnackbar(it) } }

    // 系统返回键、返回手势：先退子页；在会话/设置主标签时先回到设备标签，在设备首页时交给系统退到桌面
    BackHandler(enabled = stack.size > 1 || activeTab != MainTab.DEVICES) {
        if (stack.size > 1) core.back() else core.selectTab(MainTab.DEVICES)
    }

    Box(Modifier.fillMaxSize().background(Hero.Background)) {
        when (val s = start) {
            StartState.Starting -> Centered {
                androidx.compose.foundation.Image(painterResource(R.drawable.logo), null, Modifier.size(68.dp))
                Spacer(Modifier.height(20.dp))
                Spinner(20.dp)
            }
            is StartState.Failed -> Centered {
                Text(t("启动失败"), color = Hero.Foreground, fontSize = 22.sp, fontWeight = FontWeight.Bold)
                Text(s.message, color = Hero.Muted, fontSize = 14.5.sp, modifier = Modifier.padding(top = 8.dp, bottom = 24.dp))
                HeroButton(t("重试"), { core.start() }, Modifier.width(200.dp))
            }
            StartState.Ready -> BoxWithConstraints(Modifier.fillMaxSize()) {
                // 宽屏（折叠屏展开、平板、横屏）左右两栏；窄屏一页一页进
                val width = maxWidth
                val wide = width >= 700.dp
                SideEffect { core.wide = wide }
                val sidebarHidden by core.sidebarHidden.collectAsStateWithLifecycle()
                // 扫码页盖在最上面，宽屏时也是整屏；下面照常显示它之前那一页
                val pages = stack.filter { it != Screen.Scan }
                if (wide) {
                    val top = pages.last()
                    Row(Modifier.fillMaxSize()) {
                        val collapse = sidebarHidden && top is Screen.Term
                        AnimatedVisibility(!collapse, enter = expandHorizontally(), exit = shrinkHorizontally()) {
                            Row {
                                Box(Modifier.width((width * 0.38f).coerceIn(320.dp, 420.dp)).fillMaxHeight()) {
                                    MainTabsShell(core, selected = top)
                                }
                                Box(Modifier.width(1.dp).fillMaxHeight().background(Hero.Line))
                            }
                        }
                        Box(Modifier.weight(1f).fillMaxHeight()) {
                            Screens(core, pages, detail = true)
                        }
                    }
                } else {
                    Screens(core, pages, detail = false)
                }
                if (stack.last() == Screen.Scan) ScanScreen(core)
                remoteScreen?.let { RemoteScreenPage(core, it) }
            }
        }

        // 正在打开分享的会话：在哪一页都看得到
        if (connecting == CONNECTING_SHARE) {
            Row(
                Modifier.align(Alignment.TopCenter).statusBarsPadding().padding(start = 16.dp, end = 16.dp, top = 8.dp)
                    .shadow(12.dp, RoundedCornerShape(16.dp)).clip(RoundedCornerShape(16.dp))
                    .background(Hero.Surface).padding(horizontal = 16.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Spinner(16.dp, Hero.Accent)
                Text(t("正在打开分享的会话…"), color = Hero.Foreground, fontSize = 14.5.sp)
            }
        }

        // 提示：从顶上冒出来的小卡片，和桌面一样
        SnackbarHost(toasts, Modifier.align(Alignment.TopCenter).statusBarsPadding().padding(top = 8.dp)) { data ->
            Row(
                Modifier.padding(horizontal = 16.dp).shadow(12.dp, RoundedCornerShape(16.dp)).clip(RoundedCornerShape(16.dp))
                    .background(Hero.Surface).padding(horizontal = 16.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(data.visuals.message, color = Hero.Foreground, fontSize = 14.5.sp)
            }
        }
    }

    prompt?.let { ConnectSheet(core, it) }
    // 从浏览器、聊天点链接进来的：谁都能发这种链接，先问一句。冷启动时等 App 起来了再问
    if (incomingShare != null && start == StartState.Ready) {
        val close = { core.incomingShare.value = null }
        HeroSheet(onDismiss = close, title = t("打开别人分享的会话？")) {
            Text(t("会连接到对方的电脑。只打开信得过的人发来的链接。"), color = Hero.Muted, fontSize = 14.sp,
                textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(bottom = 16.dp))
            HeroButton(t("打开"), { core.openIncomingShare() }, Modifier.fillMaxWidth(), loading = connecting != null)
            Spacer(Modifier.height(10.dp))
            HeroButton(t("取消"), close, Modifier.fillMaxWidth(), kind = ButtonKind.Ghost)
        }
    }
    fileRequest?.let { req ->
        HeroSheet(onDismiss = { core.respondFiles(false) }, title = t("{{name}} 想发文件给你", "name" to req.name)) {
            Text(t("{{count}} 个文件：{{items}}", "count" to req.files, "items" to req.items.joinToString(t("、"))), color = Hero.Muted, fontSize = 14.sp,
                modifier = Modifier.padding(bottom = 16.dp))
            HeroButton(t("接收"), { core.respondFiles(true) }, Modifier.fillMaxWidth())
            Spacer(Modifier.height(10.dp))
            HeroButton(t("拒绝"), { core.respondFiles(false) }, Modifier.fillMaxWidth(), kind = ButtonKind.Ghost)
        }
    }
}

/** 一页一页的内容；宽屏时这是右边那一栏，首页的位置放一句提示 */
@Composable
private fun Screens(core: Core, stack: List<Screen>, detail: Boolean) {
    // 进新页从右边滑进来，退回时从左边
    var depth by remember { mutableStateOf(stack.size) }
    val forward = stack.size >= depth
    LaunchedEffect(stack.size) { depth = stack.size }
    AnimatedContent(
        targetState = stack.last(),
        transitionSpec = {
            val dir = if (forward) 1 else -1
            (slideInHorizontally(tween(260)) { it * dir / 4 } + fadeIn(tween(200)))
                .togetherWith(slideOutHorizontally(tween(260)) { -it * dir / 6 } + fadeOut(tween(160)))
        },
        label = "screen",
    ) { top ->
        when (top) {
            Screen.Home -> if (detail) DetailPlaceholder() else MainTabsShell(core)
            is Screen.Device -> DeviceScreen(core, top.endpointId)
            is Screen.Term -> TerminalScreen(core, top.key)
            Screen.Settings -> SettingsScreen(core, embedded = false)
            Screen.Relays -> RelayScreen(core)
            Screen.Permissions -> PermissionsScreen(core)
            Screen.About -> AboutScreen(core)
            Screen.Scan -> {}
        }
    }
}

/** 三个主标签（设备 / 会话 / 设置）与底部浮动导航栏 + 右侧独立“+”按钮 */
@Composable
private fun MainTabsShell(core: Core, selected: Screen? = null) {
    val activeTab by core.tab.collectAsStateWithLifecycle()
    Box(Modifier.fillMaxSize()) {
        when (activeTab) {
            MainTab.DEVICES -> HomeScreen(core, selected = selected)
            MainTab.SESSIONS -> SessionsScreen(core, selected = selected)
            MainTab.SETTINGS -> SettingsScreen(core, embedded = true)
        }
        MainTabDock(core, Modifier.align(Alignment.BottomCenter))
    }
}

/** 宽屏右边还没选东西时 */
@Composable
private fun DetailPlaceholder() {
    Column(
        Modifier.fillMaxSize().padding(32.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        androidx.compose.foundation.Image(painterResource(R.drawable.logo), null, Modifier.size(64.dp))
        Spacer(Modifier.height(18.dp))
        Text(t("从左边选一台设备，或者连接新设备。"), color = Hero.Muted, fontSize = 15.sp)
    }
}

@Composable
private fun Centered(content: @Composable () -> Unit) {
    Column(
        Modifier.fillMaxSize().padding(32.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) { content() }
}

/** 连接面板：手输设备码和密码，或者给列表里的设备填密码 */
@Composable
private fun ConnectSheet(core: Core, prompt: ConnectPrompt) {
    val connecting by core.connecting.collectAsStateWithLifecycle()
    val busy = connecting != null
    val knownDevice = prompt.endpointId != null
    var code by remember(prompt) { mutableStateOf("") }
    var password by remember(prompt) { mutableStateOf("") }
    // 密码填错再弹出来时还记着勾没勾
    var mutual by remember(prompt.endpointId, prompt.target) { mutableStateOf(false) }
    // 粘贴的不是分享链接时说一声
    var pasteError by remember { mutableStateOf<String?>(null) }
    val context = LocalContext.current
    val canSubmit = !busy && (knownDevice || code.length == 9)
    val submit = { if (canSubmit) core.submitPrompt(if (knownDevice) prompt.target else code, password, mutual) }
    HeroSheet(
        onDismiss = { if (!busy) core.prompt.value = null },
        title = if (knownDevice) t("连接 {{name}}", "name" to (prompt.name ?: t("设备"))) else t("连接新设备"),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
            if (!knownDevice) {
                Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    HeroButton(t("扫码连接"), { core.openScan() }, Modifier.fillMaxWidth(), icon = Lucide.ScanLine, enabled = !busy)
                    Text(t("在电脑上点标题栏的手机图标，会显示二维码"), color = Hero.Muted, fontSize = 12.5.sp)
                    HeroButton(t("粘贴分享链接"), {
                        val link = shareLinkInClipboard(context)
                        if (link != null) {
                            core.openShare(link)
                        } else {
                            pasteError = t("剪贴板里没有会话分享链接")
                        }
                    }, Modifier.fillMaxWidth(), kind = ButtonKind.Secondary, icon = Lucide.ClipboardPaste, enabled = !busy)
                    pasteError?.let { Text(it, color = Hero.Danger, fontSize = 12.5.sp) }
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Box(Modifier.weight(1f).height(1.dp).background(Hero.Line))
                    Text(t("或者输入设备码"), color = Hero.Muted, fontSize = 12.5.sp)
                    Box(Modifier.weight(1f).height(1.dp).background(Hero.Line))
                }
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Label(t("设备码"))
                    // 往设备码里粘贴了分享链接：直接打开那个会话
                    CodeField(code, { code = it }, enabled = !busy) { if (isShareLink(it)) core.openShare(it) }
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Label(t("配对密码"))
                HeroTextField(
                    password, { password = it }, t("输入对方的配对密码"),
                    password = true, keyboardType = KeyboardType.Password, imeAction = ImeAction.Go, onImeAction = submit, enabled = !busy,
                )
            }
            // 互相信任：连上以后请这台电脑也信任本机，和桌面连接面板里的同一个勾
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).clickable(enabled = !busy) { mutual = !mutual }.padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    Label(t("互相信任"))
                    Text(t("同时让这台电脑信任本机：以后连它不用配对密码，也不用它那边点同意。仅建议用于自己的电脑。"), color = Hero.Muted, fontSize = 12.5.sp)
                }
                HeroSwitch(mutual)
            }
            prompt.error?.let {
                Text(it, color = Hero.Danger, fontSize = 14.sp, modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                    .background(Hero.DangerSoft).padding(horizontal = 14.dp, vertical = 10.dp))
            }
            HeroButton(
                if (busy) t("等待对方同意…") else t("连接"), submit, Modifier.fillMaxWidth(),
                kind = if (knownDevice) ButtonKind.Primary else ButtonKind.Secondary,
                icon = Lucide.SquareArrowOutUpRight, enabled = canSubmit || busy, loading = busy,
            )
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                Icon(Lucide.LockKeyhole, null, Modifier.size(14.dp), tint = Hero.Muted)
                Spacer(Modifier.width(6.dp))
                Text(t("连接时对方电脑上会弹窗问要不要同意"), color = Hero.Muted, fontSize = 12.5.sp)
            }
        }
    }
}

@Composable
private fun Label(text: String) {
    Text(text, color = Hero.Foreground, fontSize = 14.sp, fontWeight = FontWeight.Medium)
}
