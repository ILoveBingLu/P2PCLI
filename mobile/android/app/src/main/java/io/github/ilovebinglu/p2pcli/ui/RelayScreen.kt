package io.github.ilovebinglu.p2pcli.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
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
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.relayHost
import io.github.ilovebinglu.p2pcli.relayKey
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.terminal.errorText
import uniffi.p2pcli_mobile.MobileRelay
import uniffi.p2pcli_mobile.MobileRelayProbe
import uniffi.p2pcli_mobile.isRelayLink
import uniffi.p2pcli_mobile.relayShareLink

/**
 * 中继：两台设备直连不上时转发加密数据的服务器。
 * 自己的中继靠导入（扫码、粘贴口令），能开关、分享、删除；连过的设备共享来的只能看、能不用。
 * 改了马上生效，会换一套网络：开着的终端会断开，对方电脑上的会话还在。一键部署是电脑上的事，手机上不做。
 */
@Composable
fun RelayScreen(core: Core) {
    val context = LocalContext.current
    val pool by core.relayPool.collectAsStateWithLifecycle()
    val probes by core.relayProbes.collectAsStateWithLifecycle()
    val probing by core.probingRelays.collectAsStateWithLifecycle()
    val saving by core.savingRelays.collectAsStateWithLifecycle()
    val error by core.relayError.collectAsStateWithLifecycle()
    // 点了哪个自己的中继（弹出操作面板）；confirmDelete 是面板换成“确定删除”
    var menuFor by remember { mutableStateOf<MobileRelay?>(null) }
    var confirmDelete by remember { mutableStateOf(false) }
    var shareLink by remember { mutableStateOf<String?>(null) }
    var pasting by remember { mutableStateOf(false) }
    val p = pool

    // 剪贴板里就是中继口令时直接导入，不然弹一个框让人粘贴
    fun paste() {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        val text = cm.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString().orEmpty()
        if (isRelayLink(text)) {
            core.importRelay(text)
        } else {
            pasting = true
        }
    }

    Column(Modifier.fillMaxSize().background(Hero.Background).statusBarsPadding().imePadding()) {
        NavBar(
            title = { NavTitle(t("中继服务器")) },
            onBack = { core.back() },
            subtitle = { if (saving) SubText(t("正在重新连网络…"), size = 12.5.sp) },
            actions = {
                if (probing) Box(Modifier.size(44.dp), contentAlignment = Alignment.Center) { Spinner() }
                else HeroIconButton(Lucide.RefreshCw, t("重新测速"), { core.probeRelays() })
            },
        )
        if (p == null) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Spinner() }
            return@Column
        }
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 28.dp)) {
            item {
                Text(t("两台设备直连不上时，加密数据经中继转发，中继看不到内容。在电脑上部署好自己的中继后，扫码或粘贴口令导进来。"),
                    color = Hero.Muted, fontSize = 13.sp, lineHeight = 19.sp, modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 14.dp, bottom = 14.dp))
            }
            error?.let {
                item {
                    Text(it, color = Hero.Danger, fontSize = 13.5.sp, modifier = Modifier.fillMaxWidth().padding(bottom = 12.dp)
                        .clip(RoundedCornerShape(12.dp)).background(Hero.DangerSoft).padding(horizontal = 14.dp, vertical = 10.dp))
                }
            }
            item {
                Group {
                    Row(
                        Modifier.fillMaxWidth().clickable(enabled = !saving) { core.saveRelays(!p.includeOfficial, p.entries) }.padding(14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            RowTitle(t("官方公共中继保底"))
                            SubText(t("自己的中继都连不上时，用官方公共中继转发。只走终端，不走远程画面。"), maxLines = 3)
                        }
                        HeroSwitch(p.includeOfficial)
                    }
                }
            }

            item { SectionHeader(t("我的中继")) }
            item {
                if (p.entries.isEmpty()) {
                    Text(t("还没有自己的中继，扫码或粘贴口令导入。"), color = Hero.Muted, fontSize = 13.5.sp, textAlign = TextAlign.Center,
                        modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Hero.Surface).padding(18.dp))
                } else {
                    Group {
                        p.entries.forEachIndexed { i, r ->
                            if (i > 0) GroupDivider()
                            HeroRow(
                                onClick = { menuFor = r; confirmDelete = false },
                                leading = {},
                                title = {
                                    RowTitle(relayName(r), modifier = Modifier.weight(1f, fill = false))
                                    if (r.allowScreen) Chip(t("允许画面"), accent = true)
                                },
                                subtitle = { HostAndStatus(r.url, if (r.enabled) probes[relayKey(r.url)] else null, probing && r.enabled) },
                                trailing = {
                                    // 开关：关了就不走这个中继，留在列表里
                                    Box(
                                        Modifier.clip(RoundedCornerShape(13.dp)).clickable(enabled = !saving) {
                                            core.saveRelays(p.includeOfficial, p.entries.map { if (it == r) it.copy(enabled = !it.enabled) else it })
                                        }.padding(4.dp),
                                    ) { HeroSwitch(r.enabled) }
                                },
                            )
                        }
                    }
                }
            }
            item {
                Row(Modifier.fillMaxWidth().padding(top = 12.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    HeroButton(t("扫码导入"), { core.openRelayScan() }, Modifier.weight(1f), kind = ButtonKind.Secondary, icon = Lucide.ScanLine, enabled = !saving)
                    HeroButton(t("粘贴口令"), { paste() }, Modifier.weight(1f), kind = ButtonKind.Secondary, icon = Lucide.ClipboardPaste, enabled = !saving)
                }
            }

            if (p.shared.isNotEmpty()) {
                item { SectionHeader(t("连过的设备共享来的中继")) }
                item {
                    Group {
                        p.shared.forEachIndexed { i, s ->
                            if (i > 0) GroupDivider()
                            HeroRow(
                                onClick = null,
                                leading = {},
                                title = { RowTitle(relayName(s.relay)) },
                                subtitle = {
                                    SubText(t("来自 {{name}}", "name" to s.fromName))
                                    HostAndStatus(s.relay.url, probes[relayKey(s.relay.url)], probing)
                                },
                                trailing = { HeroIconButton(Lucide.Trash2, t("不用这个中继"), { core.removeSharedRelay(s.relay.url) }, tint = Hero.Muted, size = 19.dp) },
                            )
                        }
                    }
                }
                item {
                    Text(t("连过的设备会把它们的中继共享给这台手机，直连不上时也会用。"),
                        color = Hero.Muted, fontSize = 12.sp, modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 8.dp))
                }
            }

            item {
                Text(t("改了马上生效，会重新连网络：开着的终端会断开，对方电脑上的会话还在。"),
                    color = Hero.Muted, fontSize = 12.sp, modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 22.dp))
            }
        }
    }

    // 自己的中继：分享、删除
    val menu = menuFor
    if (p != null && menu != null) {
        HeroSheet(onDismiss = { menuFor = null }, title = relayName(menu)) {
            if (!confirmDelete) {
                SheetAction(Lucide.SquareArrowOutUpRight, t("分享"), {
                    menuFor = null
                    shareLink = try {
                        relayShareLink(menu)
                    } catch (e: Exception) {
                        core.notices.tryEmit(errorText(e))
                        null
                    }
                }, description = t("把口令发给别人，对方导入就能用这个中继"))
                SheetAction(Lucide.Trash2, t("删除"), { confirmDelete = true }, danger = true, enabled = !saving)
            } else {
                Text(t("删掉后这台手机不再走这个中继，要用得重新导入。"), color = Hero.Muted, fontSize = 14.sp,
                    modifier = Modifier.fillMaxWidth().padding(bottom = 16.dp), textAlign = TextAlign.Center)
                HeroButton(t("删除"), {
                    menuFor = null
                    core.saveRelays(p.includeOfficial, p.entries.filter { it != menu })
                }, Modifier.fillMaxWidth(), kind = ButtonKind.Danger, icon = Lucide.Trash2, enabled = !saving)
                Spacer(Modifier.height(10.dp))
                HeroButton(t("取消"), { confirmDelete = false }, Modifier.fillMaxWidth(), kind = ButtonKind.Ghost)
            }
        }
    }

    // 分享口令：二维码给对方扫，或者复制、用系统的分享发出去
    shareLink?.let { link ->
        HeroSheet(onDismiss = { shareLink = null }, title = t("分享中继")) {
            Text(t("把这段口令发给要用这个中继的人，对方在 P2PCLI 里粘贴就能导入。口令里带着中继的密码，别公开发。"),
                color = Hero.Muted, fontSize = 13.5.sp, modifier = Modifier.padding(bottom = 12.dp))
            QrCode(link, t("中继口令二维码"))
            Text(link, color = Hero.Foreground, fontFamily = Hero.Mono, fontSize = 12.sp, maxLines = 5, overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).background(Hero.Default).padding(10.dp))
            Spacer(Modifier.height(14.dp))
            HeroButton(t("复制口令"), {
                val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                cm.setPrimaryClip(ClipData.newPlainText("P2PCLI", link))
                core.notices.tryEmit(t("口令已复制"))
            }, Modifier.fillMaxWidth(), icon = Lucide.Copy)
            Spacer(Modifier.height(10.dp))
            HeroButton(t("发给别人"), {
                val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link)
                context.startActivity(Intent.createChooser(send, t("分享中继")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            }, Modifier.fillMaxWidth(), kind = ButtonKind.Secondary, icon = Lucide.SquareArrowOutUpRight)
        }
    }

    // 剪贴板里没有口令：手动粘贴
    if (pasting) {
        var text by remember { mutableStateOf("") }
        HeroSheet(onDismiss = { pasting = false }, title = t("粘贴中继口令")) {
            Text(t("把别人发来的中继口令粘贴到这里，p2pcli://relay 开头的那段。"), color = Hero.Muted, fontSize = 13.5.sp,
                modifier = Modifier.padding(bottom = 12.dp))
            HeroTextField(text, { text = it }, "p2pcli://relay?…", keyboardType = KeyboardType.Uri, singleLine = false)
            Spacer(Modifier.height(14.dp))
            HeroButton(t("导入"), { pasting = false; core.importRelay(text.trim()) }, Modifier.fillMaxWidth(),
                enabled = text.isNotBlank() && !saving, loading = saving)
        }
    }
}

private fun relayName(r: MobileRelay): String = r.name.ifBlank { relayHost(r.url) }

/** 一行地址加测速结果：多少毫秒、离线、口令不对 */
@Composable
private fun HostAndStatus(url: String, probe: MobileRelayProbe?, probing: Boolean) {
    val status = when {
        probe == null -> if (probing) t("测速中…") to Hero.Muted else null
        !probe.online -> t("离线") to Hero.Danger
        probe.authOk == false -> t("口令不对") to Hero.Danger
        else -> (probe.rttMs?.let { t("{{ms}} 毫秒", "ms" to it) } ?: t("在线")) to Hero.Success
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(relayHost(url), color = Hero.Muted, fontSize = 12.sp, fontFamily = Hero.Mono, maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false))
        status?.let { (text, color) -> Text(text, color = color, fontSize = 12.5.sp, fontWeight = FontWeight.Medium, maxLines = 1) }
    }
}

/** 一段文字的二维码：白底、留白边，深色界面里也扫得出来（分享中继、分享会话都用它）；太长编不了时不显示 */
@Composable
fun QrCode(text: String, description: String, size: androidx.compose.ui.unit.Dp = 220.dp) {
    val qr = remember(text) { qrBitmap(text) } ?: return
    Box(Modifier.fillMaxWidth().padding(bottom = 12.dp), contentAlignment = Alignment.Center) {
        Image(qr, contentDescription = description,
            modifier = Modifier.size(size).clip(RoundedCornerShape(12.dp)).background(androidx.compose.ui.graphics.Color.White).padding(10.dp),
            // 一格一个像素的小图放大：不要插值，不然边缘发虚扫不出来
            filterQuality = androidx.compose.ui.graphics.FilterQuality.None)
    }
}

/** 口令做成二维码图片（黑白，四周留一格白边）；太长编不了时返回空 */
private fun qrBitmap(text: String): androidx.compose.ui.graphics.ImageBitmap? = try {
    val matrix = com.google.zxing.qrcode.QRCodeWriter().encode(
        text, com.google.zxing.BarcodeFormat.QR_CODE, 0, 0,
        mapOf(com.google.zxing.EncodeHintType.MARGIN to 1, com.google.zxing.EncodeHintType.CHARACTER_SET to "UTF-8"),
    )
    val w = matrix.width
    val h = matrix.height
    val pixels = IntArray(w * h) { i -> if (matrix.get(i % w, i / w)) android.graphics.Color.BLACK else android.graphics.Color.WHITE }
    android.graphics.Bitmap.createBitmap(pixels, w, h, android.graphics.Bitmap.Config.ARGB_8888).asImageBitmap()
} catch (_: Exception) {
    null
}
