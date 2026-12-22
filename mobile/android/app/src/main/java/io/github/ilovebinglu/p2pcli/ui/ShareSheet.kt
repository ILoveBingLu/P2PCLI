package io.github.ilovebinglu.p2pcli.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.SystemClock
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.terminal.errorText
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.p2pcli_mobile.SessionShareView
import uniffi.p2pcli_mobile.ShareLinkView
import uniffi.p2pcli_mobile.isShareLink

/** 链接多久内有效（对方电脑定的）。手机和对方电脑的钟可能对不上，所以从拿到链接起自己数，不直接用 expiresAt */
private const val LINK_TTL_SECS = 10 * 60L

/** 开机到现在的秒数：改系统时间、手机睡着了都不影响倒计时 */
private fun upSecs() = SystemClock.elapsedRealtime() / 1000

/** 正显示着的链接，和它什么时候过期（upSecs） */
private class MadeLink(val share: ShareLinkView, val deadline: Long)

/** 会话菜单里的“分享”：对方电脑版本太旧时变灰，说明要更新 */
@Composable
fun ShareAction(core: Core, endpointId: String, onClick: () -> Unit) {
    val supported = core.supportsSessionShare(endpointId)
    SheetAction(
        Lucide.Share2, t("分享"), onClick,
        description = if (supported) t("把这个会话分享给别的设备用") else t("对方需要更新 P2PCLI"),
        enabled = supported,
    )
}

/** 剪贴板里的会话分享链接，夹在一段话里也认；没有就是空 */
fun shareLinkInClipboard(context: Context): String? {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    return cm.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()?.takeIf { isShareLink(it) }
}

/**
 * 分享一个会话：上面是已经在用的设备，能一台台取消；下面是一条新的一次性链接，二维码给对方扫，或者复制、用系统的分享发出去。
 * 开着的时候每 2 秒看一次有没有人用上；关掉面板不作废链接（可能刚发出去）
 */
@Composable
fun SessionShareSheet(core: Core, endpointId: String, sessionId: String, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var made by remember { mutableStateOf<MadeLink?>(null) }
    /** 对方电脑上已经没有这条链接了：过期了，或者被作废了 */
    var gone by remember { mutableStateOf(false) }
    var shares by remember { mutableStateOf<List<SessionShareView>>(emptyList()) }
    var creating by remember { mutableStateOf(true) }
    var revoking by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var confirmRevoke by remember { mutableStateOf<SessionShareView?>(null) }
    var copied by remember { mutableStateOf(false) }
    var now by remember { mutableStateOf(upSecs()) }

    suspend fun create() {
        creating = true
        error = null
        try {
            val share = core.shareSession(endpointId, sessionId)
            now = upSecs()
            made = MadeLink(share, now + LINK_TTL_SECS)
            gone = false
            copied = false
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = errorText(e)
        } finally {
            creating = false
        }
    }

    suspend fun refresh() {
        val current = made
        val list = core.sessionShares(endpointId, sessionId)
        // 读的这会儿正在生成、或者换了新链接：这次的结果对不上，等下一轮
        if (creating || revoking || made !== current) return
        shares = list
        if (current != null && list.none { it.id == current.share.id }) gone = true
    }

    fun revoke(targets: List<SessionShareView>) {
        if (revoking) return
        revoking = true
        error = null
        scope.launch {
            try {
                for (s in targets) {
                    core.revokeSessionShare(endpointId, sessionId, s.id)
                    shares = shares.filter { it.id != s.id }
                    if (made?.share?.id == s.id) made = null
                }
                core.refreshSessions(endpointId)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = errorText(e)
            } finally {
                revoking = false
                confirmRevoke = null
            }
        }
    }

    // 先看已经分享给了谁，再生成新链接，然后隔 2 秒看一次；面板关了就停
    LaunchedEffect(endpointId, sessionId) {
        try {
            shares = core.sessionShares(endpointId, sessionId)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // 读不到就先不列，下面生成链接出错时会说原因
        }
        create()
        while (true) {
            delay(2000)
            try {
                refresh()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // 手机和电脑断了也不影响别人用这条链接，接着等
            }
        }
    }
    LaunchedEffect(made) {
        while (made != null) {
            now = upSecs()
            delay(1000)
        }
    }

    val link = made
    val usedBy = link?.let { m -> shares.firstOrNull { it.id == m.share.id }?.guestName }
    val left = link?.let { it.deadline - now } ?: 0L
    val devices = shares.filter { it.guestName != null }
    val unused = shares.filter { it.guestName == null && it.id != link?.share?.id }
    val target = confirmRevoke

    HeroSheet(onDismiss = onDismiss, title = if (target != null) t("取消分享") else t("分享会话")) {
        if (target != null) {
            Text(t("取消后 {{name}} 会马上断开，不能再用这个会话。", "name" to shareName(target.guestName ?: "")), color = Hero.Muted, fontSize = 14.sp,
                textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(bottom = 16.dp))
            HeroButton(t("取消分享"), { revoke(listOf(target)) }, Modifier.fillMaxWidth(), kind = ButtonKind.Danger, loading = revoking)
            Spacer(Modifier.height(10.dp))
            HeroButton(t("返回"), { confirmRevoke = null }, Modifier.fillMaxWidth(), kind = ButtonKind.Ghost, enabled = !revoking)
        } else {
            // 横屏、分享给好几台时一屏放不下，能滚
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
                devices.forEach { s ->
                    Row(
                        Modifier.fillMaxWidth().padding(bottom = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        PlatformTile(s.guestPlatform ?: "")
                        RowTitle(shareName(s.guestName ?: ""), modifier = Modifier.weight(1f))
                        HeroButton(t("取消分享"), { confirmRevoke = s }, kind = ButtonKind.Danger, height = 38.dp, enabled = !revoking)
                    }
                }
                error?.let {
                    Text(it, color = Hero.Danger, fontSize = 13.5.sp, modifier = Modifier.fillMaxWidth().padding(bottom = 12.dp)
                        .clip(RoundedCornerShape(12.dp)).background(Hero.DangerSoft).padding(horizontal = 14.dp, vertical = 10.dp))
                }
                when {
                    creating -> Box(Modifier.fillMaxWidth().height(220.dp), contentAlignment = Alignment.Center) { Spinner(22.dp, Hero.Accent) }
                    link != null && usedBy == null && !gone && left > 0 -> {
                        Text(t("对方扫码或打开链接，就能用这一个会话，不用密码。对方能在里面输入命令，只发给信得过的人。"),
                            color = Hero.Muted, fontSize = 13.5.sp, modifier = Modifier.padding(bottom = 12.dp))
                        // 链接比中继口令长，码密一些，放大一点好扫
                        QrCode(link.share.link, t("分享这个会话的二维码"), 250.dp)
                        val clock = "%d:%02d".format(left / 60, left % 60)
                        Text(t("{{time}} 后失效，只能用一次", "time" to clock), color = Hero.Muted, fontSize = 12.5.sp, textAlign = TextAlign.Center,
                            modifier = Modifier.fillMaxWidth().padding(bottom = 14.dp))
                        HeroButton(if (copied) t("已复制") else t("复制链接"), {
                            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                            cm.setPrimaryClip(ClipData.newPlainText("P2PCLI", link.share.link))
                            copied = true
                        }, Modifier.fillMaxWidth(), icon = if (copied) Lucide.Check else Lucide.Copy)
                        Spacer(Modifier.height(10.dp))
                        HeroButton(t("发给别人"), {
                            val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link.share.link)
                            context.startActivity(Intent.createChooser(send, t("分享会话")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                        }, Modifier.fillMaxWidth(), kind = ButtonKind.Secondary, icon = Lucide.Share2)
                    }
                    else -> {
                        val note = when {
                            usedBy != null -> t("{{name}} 已经能用这个会话了", "name" to shareName(usedBy))
                            link != null -> t("这条链接已失效")
                            else -> null
                        }
                        note?.let {
                            Text(it, color = if (usedBy != null) Hero.Success else Hero.Muted, fontSize = 14.5.sp, textAlign = TextAlign.Center,
                                modifier = Modifier.fillMaxWidth().padding(top = 6.dp, bottom = 14.dp))
                        }
                        val again = when {
                            link == null && error != null -> t("重试")
                            link != null && usedBy == null -> t("重新生成")
                            else -> t("再分享给一台设备")
                        }
                        HeroButton(again, { scope.launch { create() } }, Modifier.fillMaxWidth(), kind = ButtonKind.Secondary, enabled = !revoking)
                    }
                }
                // 以前生成了没人用的：可能发给过别人，合成一行，要的话一起作废
                if (unused.isNotEmpty()) {
                    Row(Modifier.fillMaxWidth().padding(top = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(t("还有 {{count}} 条没用的链接", "count" to unused.size), color = Hero.Muted, fontSize = 13.5.sp,
                            modifier = Modifier.weight(1f).padding(start = 4.dp))
                        HeroButton(t("作废"), { revoke(unused) }, kind = ButtonKind.Ghost, height = 38.dp, enabled = !creating && !revoking)
                    }
                }
            }
        }
    }
}
