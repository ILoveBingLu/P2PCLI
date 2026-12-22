package io.github.ilovebinglu.p2pcli.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.ilovebinglu.p2pcli.ConnectPrompt
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.MainTab
import io.github.ilovebinglu.p2pcli.Screen
import io.github.ilovebinglu.p2pcli.limitedDevice
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.terminal.RemoteTerminal
import kotlinx.coroutines.delay
import uniffi.p2pcli_mobile.AgentState
import uniffi.p2pcli_mobile.DeviceView
import uniffi.p2pcli_mobile.SessionView

/**
 * 底部浮动主导航栏：[ 设备 · 会话 · 设置 ]  (+)
 * 左侧胶囊放三个固定主标签，右侧独立圆形“+”弹出连接菜单（扫码连接 / 输入设备码）。
 */
@Composable
fun MainTabDock(core: Core, modifier: Modifier = Modifier) {
    val activeTab by core.tab.collectAsStateWithLifecycle()
    val overview by core.overview.collectAsStateWithLifecycle()
    val sessions by core.sessions.collectAsStateWithLifecycle()
    val connecting by core.connecting.collectAsStateWithLifecycle()
    var showAddMenu by remember { mutableStateOf(false) }
    val context = LocalContext.current

    val waitingCount = remember(overview, sessions) {
        val seen = HashSet<String>()
        var count = 0
        for (d in overview?.devices.orEmpty()) {
            if (!seen.add(d.endpointId)) continue
            val list = sessions[d.endpointId]?.list ?: d.sessions
            val seenSessions = HashSet<String>()
            for (s in list) {
                if (!seenSessions.add(s.id)) continue
                val a = s.agent
                if (a != null && (a.state == AgentState.WAITING || a.stalled)) count++
            }
        }
        count
    }

    Row(
        modifier = modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(horizontal = 16.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            modifier = Modifier
                .weight(1f)
                .height(58.dp)
                .shadow(16.dp, RoundedCornerShape(29.dp))
                .clip(RoundedCornerShape(29.dp))
                .background(Hero.Surface.copy(alpha = 0.96f))
                .border(1.dp, Hero.Line, RoundedCornerShape(29.dp))
                .padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DockTabItem(
                label = t("设备"),
                icon = Lucide.Monitor,
                selected = activeTab == MainTab.DEVICES,
                badge = 0,
                modifier = Modifier.weight(1f),
                onClick = { core.selectTab(MainTab.DEVICES) },
            )
            DockTabItem(
                label = t("会话"),
                icon = Lucide.SquareTerminal,
                selected = activeTab == MainTab.SESSIONS,
                badge = waitingCount,
                modifier = Modifier.weight(1f),
                onClick = { core.selectTab(MainTab.SESSIONS) },
            )
            DockTabItem(
                label = t("设置"),
                icon = Lucide.Settings,
                selected = activeTab == MainTab.SETTINGS,
                badge = 0,
                modifier = Modifier.weight(1f),
                onClick = { core.selectTab(MainTab.SETTINGS) },
            )
        }

        val addEnabled = connecting == null
        Box(
            modifier = Modifier
                .size(58.dp)
                .shadow(16.dp, CircleShape)
                .clip(CircleShape)
                .background(Hero.Surface.copy(alpha = 0.96f))
                .border(1.dp, Hero.Line, CircleShape)
                .alpha(if (addEnabled) 1f else 0.45f)
                .clickable(enabled = addEnabled) { showAddMenu = true },
            contentAlignment = Alignment.Center,
        ) {
            Icon(Lucide.Plus, contentDescription = t("连接新设备"), modifier = Modifier.size(22.dp), tint = Hero.Foreground)
        }
    }

    if (showAddMenu) {
        HeroSheet(onDismiss = { showAddMenu = false }, title = t("连接新设备")) {
            SheetAction(
                icon = Lucide.ScanLine,
                label = t("扫码连接"),
                onClick = {
                    showAddMenu = false
                    core.openScan()
                },
                description = t("在电脑上点标题栏的手机图标，会显示二维码"),
            )
            SheetAction(
                icon = Lucide.KeyRound,
                label = t("输入设备码"),
                onClick = {
                    showAddMenu = false
                    core.prompt.value = ConnectPrompt()
                },
            )
            SheetAction(
                icon = Lucide.ClipboardPaste,
                label = t("粘贴分享链接"),
                onClick = {
                    showAddMenu = false
                    val link = shareLinkInClipboard(context)
                    if (link != null) core.openShare(link) else core.notices.tryEmit(t("剪贴板里没有会话分享链接"))
                },
                description = t("用别人分享给你的会话"),
            )
        }
    }
}

@Composable
private fun DockTabItem(
    label: String,
    icon: ImageVector,
    selected: Boolean,
    badge: Int,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val tint = if (selected) Hero.Accent else Hero.Muted
    Column(
        modifier = modifier
            .height(50.dp)
            .clip(RoundedCornerShape(25.dp))
            .background(if (selected) Hero.Foreground.copy(alpha = 0.1f) else Color.Transparent)
            .clickable(onClick = onClick)
            .padding(horizontal = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Box {
            Icon(icon, contentDescription = label, modifier = Modifier.size(19.dp), tint = tint)
            if (badge > 0) {
                Box(
                    Modifier
                        .align(Alignment.TopEnd)
                        .offset(x = 4.dp, y = (-2).dp)
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(Hero.Warning),
                )
            }
        }
        Spacer(Modifier.height(2.dp))
        Text(
            text = label,
            color = tint,
            fontSize = 11.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

private data class DeviceSessionGroup(
    val device: DeviceView,
    val connected: Boolean,
    val sessions: List<SessionView>,
    val titles: Map<String, String>,
)

private data class SessionActionTarget(
    val endpointId: String,
    val session: SessionView,
    val title: String,
)

/** 跨设备会话总览页：正在使用的终端 + 各设备上的后台会话 */
@Composable
fun SessionsScreen(core: Core, selected: Screen? = null) {
    val overview by core.overview.collectAsStateWithLifecycle()
    val conns by core.conns.collectAsStateWithLifecycle()
    val terms by core.terms.collectAsStateWithLifecycle()
    val sessions by core.sessions.collectAsStateWithLifecycle()
    val connecting by core.connecting.collectAsStateWithLifecycle()

    val selectedTerm = (selected as? Screen.Term)?.key
    var menuFor by remember { mutableStateOf<SessionActionTarget?>(null) }
    var confirmEnd by remember { mutableStateOf(false) }
    var renameFor by remember { mutableStateOf<SessionActionTarget?>(null) }
    var shareFor by remember { mutableStateOf<SessionActionTarget?>(null) }
    var termMenuFor by remember { mutableStateOf<RemoteTerminal?>(null) }

    LaunchedEffect(Unit) {
        while (true) {
            core.refreshAllSessions()
            delay(3000)
        }
    }

    val devices = overview?.devices.orEmpty()
    val groups = remember(devices, conns, sessions) {
        val seenDevices = HashSet<String>()
        val result = mutableListOf<DeviceSessionGroup>()
        for (d in devices) {
            if (!seenDevices.add(d.endpointId)) continue
            val connected = conns.containsKey(d.endpointId)
            val raw = sessions[d.endpointId]?.list ?: d.sessions
            val seenSessions = HashSet<String>()
            val list = raw
                .sortedWith(compareBy<SessionView> { sessionPriority(it) }.thenByDescending { it.createdAt })
                .filter { seenSessions.add(it.id) }
            if (list.isNotEmpty()) {
                result += DeviceSessionGroup(d, connected, list, sessionTitles(raw))
            }
        }
        result.sortedWith(
            compareByDescending<DeviceSessionGroup> { g -> g.sessions.any { it.agent?.state == AgentState.WAITING || it.agent?.stalled == true } }
                .thenByDescending { it.connected },
        )
    }

    val openByDevice = remember(terms) {
        terms.filter { it.state != RemoteTerminal.State.CLOSED }
            .groupBy { it.endpointId }
            .mapValues { (_, list) -> list.mapNotNull { it.sessionId }.toSet() }
    }
    val empty = terms.isEmpty() && groups.isEmpty()

    Column(Modifier.fillMaxSize().background(Hero.Background).statusBarsPadding()) {
        Row(
            Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 14.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                t("会话"),
                color = Hero.Foreground,
                fontSize = 26.sp,
                fontWeight = FontWeight.Bold,
                modifier = Modifier.weight(1f),
            )
            HeroIconButton(Lucide.RefreshCw, t("刷新会话"), { core.refreshAllSessions() })
        }

        LazyColumn(
            Modifier.weight(1f).fillMaxWidth(),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 104.dp),
        ) {
            if (empty) {
                item {
                    EmptyMessage(
                        title = t("还没有活跃会话"),
                        text = t("在设备页打开电脑新建终端或启动 AI，所有设备的会话都会汇总在这里。"),
                    ) {
                        HeroButton(t("前往设备"), { core.selectTab(MainTab.DEVICES) }, Modifier.fillMaxWidth(), icon = Lucide.Monitor)
                    }
                }
                return@LazyColumn
            }

            if (terms.isNotEmpty()) {
                item { SectionHeader(t("正在使用")) }
                item {
                    Group {
                        terms.forEachIndexed { i, term ->
                            if (i > 0) GroupDivider()
                            val list = sessions[term.endpointId]?.list.orEmpty()
                            val agent = list.firstOrNull { it.id == term.sessionId }?.agent?.takeIf { term.state == RemoteTerminal.State.OPEN }
                            val device = devices.firstOrNull { it.endpointId == term.endpointId }
                            HeroRow(
                                onClick = { core.openTerminal(term.endpointId, term.sessionId) },
                                onLongClick = { termMenuFor = term },
                                selected = term.key == selectedTerm,
                                leading = {
                                    Tile(dimmed = term.state == RemoteTerminal.State.CLOSED) {
                                        if (agent != null) AgentIcon(agent.kind)
                                        else Icon(Lucide.SquareTerminal, null, Modifier.size(20.dp), tint = Hero.Foreground)
                                    }
                                },
                                title = {
                                    RowTitle(term.sessionId?.let { sessionTitles(list)[it] } ?: t("新终端"), modifier = Modifier.weight(1f, fill = false))
                                },
                                subtitle = {
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                                        SubText((device?.remark ?: device?.name ?: "") + if (term.state == RemoteTerminal.State.CLOSED) " · " + t("已断开") else "")
                                        agent?.let { AgentStateLabel(it) }
                                    }
                                },
                            )
                        }
                    }
                }
            }

            groups.forEach { group ->
                val eid = group.device.endpointId
                val openIds = openByDevice[eid].orEmpty()
                item(key = "header-$eid") {
                    Row(
                        Modifier.fillMaxWidth().padding(start = 4.dp, end = 4.dp, top = 18.dp, bottom = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Box(
                            Modifier
                                .size(7.dp)
                                .clip(CircleShape)
                                .background(if (group.connected) Hero.Success else Hero.Muted.copy(alpha = 0.6f)),
                        )
                        Text(
                            text = group.device.remark ?: group.device.name,
                            color = Hero.Muted,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        if (connecting == eid) {
                            Spinner(14.dp, Hero.Accent)
                        }
                        Text(
                            text = t("管理"),
                            color = Hero.Accent,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .clickable(enabled = connecting == null) { core.openDevice(group.device) }
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                    }
                }
                item(key = "group-$eid") {
                    Group {
                        group.sessions.forEachIndexed { i, s ->
                            if (i > 0) GroupDivider()
                            val title = group.titles[s.id] ?: t("会话")
                            val opened = s.id in openIds
                            HeroRow(
                                onClick = { core.openSessionFromOverview(eid, s.id) },
                                onLongClick = if (group.connected) {
                                    {
                                        menuFor = SessionActionTarget(eid, s, title)
                                        confirmEnd = false
                                    }
                                } else null,
                                enabled = connecting == null || connecting == eid,
                                leading = {
                                    Tile {
                                        val a = s.agent
                                        if (a != null) AgentIcon(a.kind)
                                        else Icon(Lucide.SquareTerminal, null, Modifier.size(20.dp), tint = Hero.Foreground)
                                    }
                                },
                                title = {
                                    RowTitle(title, modifier = Modifier.weight(1f, fill = false))
                                    if (opened) Chip(t("已打开"), accent = true)
                                },
                                subtitle = {
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                                        val a = s.agent
                                        if (a != null) AgentStateLabel(a)
                                        else s.command?.let { SubText(it, mono = true, size = 12.sp) }
                                        val path = shortPath(s.currentPath)
                                        if (path.isNotEmpty()) SubText(path, mono = true, size = 12.sp)
                                    }
                                    shareNote(s)?.let { SubText(it, Hero.Accent, size = 12.sp) }
                                    SubText(t("{{time}}创建", "time" to relativeTime(s.createdAt)), size = 12.sp)
                                },
                                trailing = {
                                    Icon(Lucide.ChevronRight, null, Modifier.size(18.dp), tint = Hero.Muted.copy(alpha = 0.7f))
                                },
                            )
                        }
                    }
                }
            }
        }
    }

    menuFor?.let { target ->
        HeroSheet(onDismiss = { menuFor = null }, title = target.title) {
            if (!confirmEnd) {
                SheetAction(Lucide.SquareArrowOutUpRight, t("打开"), {
                    menuFor = null
                    core.openSessionFromOverview(target.endpointId, target.session.id)
                })
                SheetAction(Lucide.Pencil, t("重命名"), {
                    menuFor = null
                    renameFor = target
                })
                // 别人分享来的只能用，不能再分享、不能结束
                if (target.session.sharedBy == null && !limitedDevice(conns, overview, target.endpointId)) {
                    ShareAction(core, target.endpointId) {
                        menuFor = null
                        shareFor = target
                    }
                    SheetAction(
                        Lucide.Trash2,
                        t("结束会话"),
                        { confirmEnd = true },
                        description = t("关掉对方电脑上的这个会话和里面运行的程序"),
                        danger = true,
                    )
                }
            } else {
                Text(
                    t("结束后里面运行的程序会被关掉，没保存的内容会丢失。"),
                    color = Hero.Muted,
                    fontSize = 14.sp,
                    modifier = Modifier.fillMaxWidth().padding(bottom = 16.dp),
                    textAlign = TextAlign.Center,
                )
                HeroButton(
                    t("结束会话"),
                    {
                        menuFor = null
                        core.endSession(target.endpointId, target.session.id)
                    },
                    Modifier.fillMaxWidth(),
                    kind = ButtonKind.Danger,
                    icon = Lucide.Trash2,
                )
                Spacer(Modifier.height(10.dp))
                HeroButton(t("取消"), { confirmEnd = false }, Modifier.fillMaxWidth(), kind = ButtonKind.Ghost)
            }
        }
    }

    renameFor?.let { target ->
        RemarkSheet(core, target.endpointId, target.session.id, target.session.remark) { renameFor = null }
    }

    shareFor?.let { target ->
        SessionShareSheet(core, target.endpointId, target.session.id) { shareFor = null }
    }

    termMenuFor?.let { term ->
        val list = sessions[term.endpointId]?.list.orEmpty()
        val title = term.sessionId?.let { sessionTitles(list)[it] } ?: t("新终端")
        HeroSheet(onDismiss = { termMenuFor = null }, title = title) {
            SheetAction(Lucide.SquareArrowOutUpRight, t("打开"), {
                termMenuFor = null
                core.openTerminal(term.endpointId, term.sessionId)
            })
            SheetAction(Lucide.X, t("关闭终端"), {
                termMenuFor = null
                core.closeTerminal(term.key)
            }, danger = true)
        }
    }
}

private fun sessionPriority(s: SessionView): Int {
    val a = s.agent ?: return 4
    return when {
        a.state == AgentState.WAITING -> 0
        a.stalled -> 1
        a.state == AgentState.WORKING -> 2
        else -> 3
    }
}
