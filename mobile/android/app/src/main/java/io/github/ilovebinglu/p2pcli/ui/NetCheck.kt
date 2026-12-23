package io.github.ilovebinglu.p2pcli.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.NetWatcher
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.terminal.errorText
import io.github.ilovebinglu.p2pcli.tr
import kotlinx.coroutines.CancellationException
import uniffi.p2pcli_mobile.NatFiltering
import uniffi.p2pcli_mobile.NatPorts
import uniffi.p2pcli_mobile.NatType
import uniffi.p2pcli_mobile.NetCheck
import uniffi.p2pcli_mobile.NetRating
import uniffi.p2pcli_mobile.ServerState

private fun kindName(k: NetWatcher.Kind?): String = when (k) {
    NetWatcher.Kind.WIFI -> t("Wi-Fi")
    NetWatcher.Kind.CELLULAR -> t("手机流量")
    NetWatcher.Kind.OTHER -> t("其他网络")
    NetWatcher.Kind.NONE -> t("没有网络")
    null -> "—"
}

private fun ratingTitle(r: NetRating): String = when (r) {
    NetRating.GOOD -> t("直连条件优秀")
    NetRating.FAIR -> t("一般能直连")
    NetRating.POOR -> t("较难直连")
    NetRating.UNKNOWN -> t("没测出来")
}

private fun ratingColor(r: NetRating): Color = if (r == NetRating.GOOD || r == NetRating.FAIR) Hero.Success else Hero.Warning

/** 首页的入口：没测过时说它是干什么的，测过了直接显示结论 */
@Composable
fun NetCheckRow(core: Core) {
    val kind by core.net.kind.collectAsStateWithLifecycle()
    val result by core.net.result.collectAsStateWithLifecycle()
    var open by remember { mutableStateOf(false) }
    val r = result
    val color = r?.let { ratingColor(it.rating) } ?: Hero.Accent
    Column(Modifier.padding(top = 10.dp)) {
        Group {
            HeroRow(
                onClick = { open = true },
                leading = {
                    Box(Modifier.size(42.dp).clip(RoundedCornerShape(21.dp)).background(color.copy(alpha = 0.16f)), contentAlignment = Alignment.Center) {
                        Icon(Lucide.Activity, null, Modifier.size(20.dp), tint = color)
                    }
                },
                title = { RowTitle(t("网络诊断")) },
                subtitle = {
                    when {
                        kind == NetWatcher.Kind.NONE -> SubText(t("没有网络"), Hero.Warning)
                        r != null -> SubText("${kindName(kind)} · ${ratingTitle(r.rating)}", color)
                        else -> SubText(t("看看这台手机的网络好不好直连"))
                    }
                },
                trailing = { Icon(Lucide.ChevronRight, null, Modifier.size(18.dp), tint = Hero.Muted.copy(alpha = 0.7f)) },
            )
        }
    }
    if (open) NetCheckSheet(core) { open = false }
}

/**
 * 网络诊断：测这台手机的网络好不好直连。从首页、远控的连接详情里进；进来就测，换了网自动重测。
 * 检测和桌面端是同一套，结论和建议按手机写
 */
@Composable
fun NetCheckSheet(core: Core, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val kind by core.net.kind.collectAsStateWithLifecycle()
    val changes by core.net.changes.collectAsStateWithLifecycle()
    val result by core.net.result.collectAsStateWithLifecycle()
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(true) }
    // 每点一次“重新检测”加一
    var runs by remember { mutableIntStateOf(0) }

    LaunchedEffect(runs, changes) {
        busy = true
        error = null
        try {
            core.net.result.value = core.checkNetwork()
        } catch (e: CancellationException) {
            // 测到一半换了网、又点了一次：这次的不算，新的那次接着测
            throw e
        } catch (e: Exception) {
            core.net.result.value = null
            error = errorText(e)
        }
        busy = false
    }

    HeroSheet(onDismiss = onDismiss, title = t("网络诊断")) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            val r = result
            SheetGroup {
                val err = error
                when {
                    kind == NetWatcher.Kind.NONE -> Verdict(false, Hero.Danger, t("没有网络"), t("先连上 Wi-Fi 或打开手机流量。"))
                    busy -> Row(
                        Modifier.fillMaxWidth().padding(16.dp), verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Spinner(20.dp)
                        Text(t("正在检测网络，请稍候…"), color = Hero.Muted, fontSize = 14.5.sp)
                    }
                    err != null -> Verdict(false, Hero.Danger, t("检测失败"), err)
                    r != null -> Verdict(r.rating == NetRating.GOOD || r.rating == NetRating.FAIR, ratingColor(r.rating), ratingTitle(r.rating), explain(r))
                }
            }
            Text(t("直连要看两边的网络，这里测的只是这台手机。"), color = Hero.Muted, fontSize = 12.5.sp, modifier = Modifier.padding(start = 4.dp, top = 8.dp))

            val tips = r?.let { tips(it, kind) }.orEmpty()
            if (tips.isNotEmpty()) {
                SheetLabel(t("建议"))
                SheetGroup {
                    tips.forEachIndexed { i, tip ->
                        if (i > 0) GroupDivider()
                        Row(Modifier.fillMaxWidth().padding(14.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Icon(Lucide.Info, null, Modifier.size(18.dp), tint = Hero.Accent)
                            Text(tip, color = Hero.Foreground, fontSize = 14.sp, lineHeight = 20.sp)
                        }
                    }
                }
            }

            SheetLabel(t("网络"))
            SheetGroup {
                InfoRow(t("当前网络"), kindName(kind), divider = false)
                if (r != null) {
                    InfoRow(t("公网 IPv6"), r.ipv6.firstOrNull() ?: r.ipv6Outbound?.let { t("{{addr}}（路由器转换后的出口）", "addr" to it) } ?: t("未检测到"),
                        color = if (r.rating == NetRating.GOOD) Hero.Success else Hero.Muted)
                    InfoRow(t("公网 IPv4"), r.ipv4 ?: t("未检测到"))
                    InfoRow(t("NAT 类型"), natName(r.nat), color = when (r.nat) {
                        NatType.SYMMETRIC -> Hero.Warning
                        NatType.UNKNOWN -> Hero.Muted
                        else -> Hero.Success
                    })
                    r.ports?.let { InfoRow(t("端口分配"), portsName(it, r.portStep)) }
                    r.filtering?.let { InfoRow(t("来包限制"), filteringName(it)) }
                }
            }

            if (r != null) {
                Spacer(Modifier.height(12.dp))
                SheetGroup {
                    r.server?.let { s ->
                        when (s) {
                            is ServerState.Online -> InfoRow(t("牵线服务器"), t("在线"), divider = false, color = Hero.Success)
                            is ServerState.Offline -> InfoRow(t("牵线服务器"), t("离线"), divider = false, color = Hero.Danger)
                            else -> InfoRow(t("牵线服务器"), t("连接中"), divider = false)
                        }
                    }
                    InfoRow(
                        t("中继连接"),
                        if (r.relayConnected) t("已连接{{value}}", "value" to (r.relayRttMs?.let { " · $it ms" } ?: "")) else t("未连接"),
                        divider = r.server != null, color = if (r.relayConnected) Hero.Success else Hero.Warning,
                    )
                }
            }
            Spacer(Modifier.height(16.dp))
            HeroButton(t("重新检测"), { runs++ }, Modifier.fillMaxWidth(), enabled = !busy, icon = Lucide.RefreshCw)
            if (r != null) {
                Spacer(Modifier.height(10.dp))
                HeroButton(t("复制检测结果"), {
                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                    cm.setPrimaryClip(ClipData.newPlainText("network", report(r, kind)))
                    core.notices.tryEmit(t("已复制"))
                }, Modifier.fillMaxWidth(), kind = ButtonKind.Secondary, icon = Lucide.Copy)
                Text(t("结果里有你的公网地址，只发给信得过的人。"), color = Hero.Muted, fontSize = 12.5.sp, modifier = Modifier.padding(start = 4.dp, top = 8.dp))
            }
        }
    }
}

@Composable
private fun Verdict(ok: Boolean, color: Color, title: String, text: String) {
    Row(Modifier.fillMaxWidth().padding(14.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Icon(if (ok) Lucide.Check else Lucide.TriangleAlert, null, Modifier.size(24.dp), tint = color)
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(title, color = color, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
            Text(text, color = Hero.Muted, fontSize = 14.sp, lineHeight = 20.sp)
        }
    }
}

private fun explain(r: NetCheck): String = when (r.rating) {
    NetRating.GOOD -> if (r.ipv6.isEmpty()) t("路由器能把 IPv6 转到公网。对方也有 IPv6 时，一般能打洞直连。")
        else t("有公网 IPv6。对方也有 IPv6 时，一般不用打洞就能直接连上。")
    NetRating.FAIR -> t("没有公网 IPv6，但 IPv4 打洞一般能成功。")
    NetRating.POOR -> t("没有公网 IPv6，IPv4 又是对称 NAT。对方网络好时还能直连，不然要走中继，会慢一些。")
    NetRating.UNKNOWN -> t("可能是网络不通，或者检测被拦住了。连接时还是会自动尝试直连，不通就走中继。")
}

private fun tips(r: NetCheck, kind: NetWatcher.Kind?): List<String> = buildList {
    r.proxy?.let {
        add(if (r.proxyBlocking) t("手机上开着 VPN 或代理（{{name}}），多半会挡住直连。关掉它再测一次。", "name" to tr(it))
            else t("手机上开着 VPN 或代理（{{name}}）。连不上直连时，可以先关掉它试试。", "name" to tr(it)))
    }
    if (r.rating == NetRating.POOR || r.rating == NetRating.UNKNOWN) {
        add(if (kind == NetWatcher.Kind.CELLULAR) t("换个 Wi-Fi 再测一次，家里的宽带一般更容易直连。")
            else t("关掉 Wi-Fi，用手机流量再测一次。手机流量一般有 IPv6，往往比公共 Wi-Fi 更容易直连。"))
        add(t("在“中继服务器”里加一个自己的中继，直连不上时也能用。"))
    }
    if (r.server is ServerState.Offline) add(t("牵线服务器连不上，暂时不能用设备码连接。同一个局域网里的设备还能连。"))
}

private fun natName(n: NatType): String = when (n) {
    NatType.OPEN -> t("无 NAT")
    NatType.CONE -> t("锥形 NAT")
    NatType.SYMMETRIC -> t("对称 NAT")
    NatType.UNKNOWN -> t("未知")
}

private fun portsName(p: NatPorts, step: Int?): String = when (p) {
    NatPorts.SAME -> t("不变（发给谁都是同一个端口）")
    NatPorts.SEQUENTIAL -> t("按顺序（每次 {{step}}），会猜端口帮打洞", "step" to (step?.let { if (it > 0) "+$it" else "$it" } ?: ""))
    NatPorts.RANDOM -> t("随机，猜不了")
}

private fun filteringName(f: NatFiltering): String = when (f) {
    NatFiltering.OPEN -> t("不限（谁发来的都收）")
    NatFiltering.ADDRESS -> t("只收发过包的 IP")
    NatFiltering.ADDRESS_PORT -> t("只收发过包的 IP 和端口")
}

private fun report(r: NetCheck, kind: NetWatcher.Kind?): String = buildList {
    add("P2PCLI " + t("网络诊断"))
    add(ratingTitle(r.rating))
    add("${t("当前网络")}: ${kindName(kind)}")
    add("${t("公网 IPv6")}: ${r.ipv6.joinToString().ifEmpty { r.ipv6Outbound ?: t("未检测到") }}")
    add("${t("公网 IPv4")}: ${r.ipv4 ?: t("未检测到")}")
    add("${t("NAT 类型")}: ${natName(r.nat)}")
    r.ports?.let { add("${t("端口分配")}: ${portsName(it, r.portStep)}") }
    r.filtering?.let { add("${t("来包限制")}: ${filteringName(it)}") }
    r.proxy?.let { add("VPN: ${tr(it)}") }
    (r.server as? ServerState.Offline)?.let { add("${t("牵线服务器")}: ${tr(it.error)}") }
    add("${t("中继连接")}: " + if (r.relayConnected) "${r.relay.orEmpty()} ${r.relayRttMs?.let { "$it ms" }.orEmpty()}" else t("未连接"))
}.joinToString("\n")
