package io.github.ilovebinglu.p2pcli.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.R
import io.github.ilovebinglu.p2pcli.t
import uniffi.p2pcli_mobile.SettingsView

private const val SITE_URL = "https://www.p2pcli.cn"
private const val REPO_URL = "https://github.com/ILoveBingLu/P2PCLI"

/** logo 里的两个颜色：头图卡片角落的光晕用（和桌面关于面板一样） */
private val Mint = Color(0xFF34D399)
private val Sky = Color(0xFF60A5FA)

/** 版本徽章：和桌面关于面板同一套暗金色 */
private val BadgeText = Color(0xFFE7C477)
private val BadgeBg = Color(0xFF17130C)
private val BadgeBorder = Color(0xFFB78C3F).copy(alpha = 0.5f)

/** 设置 → 关于：头图、官网和文档、开源项目、本机版本和公钥 */
@Composable
fun AboutScreen(core: Core) {
    val view by core.settings.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { core.ensureSettingsLoaded() }
    val v = view
    Column(Modifier.fillMaxSize().background(Hero.Background).statusBarsPadding()) {
        NavBar(title = { NavTitle(t("关于")) }, onBack = { core.back() })
        if (v == null) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Spinner() }
            return@Column
        }
        AboutContent(core, v)
    }
}

@Composable
private fun AboutContent(core: Core, v: SettingsView) {
    val context = LocalContext.current
    // 页面延伸到系统手势条底下：最后一行往上让开它
    val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 28.dp + navBottom)) {
        item { HeroCard(v.appVersion) }

        item { SectionHeader(t("了解 P2PCLI")) }
        item {
            Group {
                LinkRow(Lucide.Globe, t("官网"), "www.p2pcli.cn") { open(context, SITE_URL) }
                GroupDivider()
                LinkRow(Lucide.BookOpen, t("使用说明")) { open(context, "$SITE_URL/docs?doc=usage") }
                GroupDivider()
                LinkRow(Lucide.ScrollText, t("更新日志")) { open(context, "$SITE_URL/changelog") }
                GroupDivider()
                LinkRow(Lucide.ShieldCheck, t("隐私政策")) { open(context, "$SITE_URL/privacy/") }
            }
        }

        item { SectionHeader(t("开源项目")) }
        item {
            Group {
                // GitHub 的 mark 没留边，画小一点和旁边的线条图标看着一样大
                LinkRow(ImageVector.vectorResource(R.drawable.ic_brand_github), t("GitHub 项目"), iconSize = 18.dp) { open(context, REPO_URL) }
                GroupDivider()
                LinkRow(Lucide.Bug, t("反馈问题")) { open(context, "$REPO_URL/issues") }
                GroupDivider()
                LinkRow(Lucide.Package, t("版本发布")) { open(context, "$REPO_URL/releases") }
            }
        }
        item {
            Text(t("项目开源，觉得好用欢迎点个 Star，遇到问题也可以直接提。"), color = Hero.Muted, fontSize = 12.sp,
                modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 8.dp))
        }

        item { SectionHeader(t("本设备")) }
        item {
            Group {
                HeroRow(
                    onClick = null,
                    leading = { Icon(Lucide.Info, null, Modifier.size(21.dp), tint = Hero.Accent) },
                    title = { RowTitle(t("版本")) },
                    trailing = { Text(v.appVersion ?: t("未知"), color = Hero.Muted, fontSize = 13.sp, fontFamily = Hero.Mono) },
                )
                GroupDivider()
                HeroRow(
                    onClick = {
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                        cm.setPrimaryClip(ClipData.newPlainText("P2PCLI", v.endpointId))
                        core.notices.tryEmit(t("公钥已复制"))
                    },
                    leading = { Icon(Lucide.KeyRound, null, Modifier.size(21.dp), tint = Hero.Accent) },
                    title = { RowTitle(t("本机公钥")) },
                    trailing = {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(v.endpointId.take(10) + "…" + v.endpointId.takeLast(6), color = Hero.Muted, fontSize = 13.sp, fontFamily = Hero.Mono)
                            Icon(Lucide.Copy, null, Modifier.size(16.dp), tint = Hero.Muted)
                        }
                    },
                )
            }
        }

        item {
            Column(
                Modifier.fillMaxWidth().padding(top = 32.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text("Rust × iroh × Jetpack Compose", color = Hero.Muted.copy(alpha = 0.8f), fontSize = 12.sp)
                Text(t("© 2026 ILoveBingLu · MIT 开源协议"), color = Hero.Muted.copy(alpha = 0.6f), fontSize = 12.sp)
            }
        }
    }
}

/** 顶上的头图卡片：logo、名字、版本、一句话介绍；左上、右下两团淡淡的光晕 */
@Composable
private fun HeroCard(version: String?) {
    val shape = RoundedCornerShape(24.dp)
    Column(
        Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(Hero.Surface)
            // 径向渐变画光晕，不用模糊（安卓 12 以下没有），老系统上一样显示
            .drawBehind {
                val r = size.maxDimension * 0.55f
                drawRect(Brush.radialGradient(listOf(Mint.copy(alpha = 0.18f), Color.Transparent), center = Offset(size.width * 0.06f, size.height * 0.04f), radius = r))
                drawRect(Brush.radialGradient(listOf(Sky.copy(alpha = 0.18f), Color.Transparent), center = Offset(size.width * 0.94f, size.height * 0.96f), radius = r * 1.1f))
            }
            .padding(start = 20.dp, end = 20.dp, top = 32.dp, bottom = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Image(painterResource(R.drawable.logo), null, Modifier.size(76.dp))
        Spacer(Modifier.height(14.dp))
        Text("P2PCLI", color = Hero.Foreground, fontSize = 26.sp, fontWeight = FontWeight.Bold)
        if (version != null) {
            Spacer(Modifier.height(8.dp))
            val pill = RoundedCornerShape(999.dp)
            Text(
                "v$version",
                color = BadgeText,
                fontSize = 12.sp,
                fontFamily = Hero.Mono,
                fontWeight = FontWeight.Medium,
                modifier = Modifier.clip(pill).background(BadgeBg).border(1.dp, BadgeBorder, pill).padding(horizontal = 10.dp, vertical = 2.dp),
            )
        }
        Spacer(Modifier.height(10.dp))
        Text(t("点对点远程终端"), color = Hero.Muted, fontSize = 14.sp)
        Spacer(Modifier.height(18.dp))
        Text(
            t("扫码或输入设备码，就能在手机上用另一台电脑的终端。Claude Code、Codex 这类命令行 AI 直接用那台电脑上的账号和环境运行。"),
            color = Hero.Muted,
            fontSize = 13.5.sp,
            lineHeight = 21.sp,
            textAlign = TextAlign.Center,
        )
    }
}

/** 一行外链：左边图标和名字，右边可选的灰字和外链图标 */
@Composable
private fun LinkRow(icon: ImageVector, title: String, value: String? = null, iconSize: Dp = 21.dp, onClick: () -> Unit) {
    HeroRow(
        onClick = onClick,
        leading = {
            Box(Modifier.size(21.dp), contentAlignment = Alignment.Center) { Icon(icon, null, Modifier.size(iconSize), tint = Hero.Accent) }
        },
        title = { RowTitle(title) },
        trailing = {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                value?.let { Text(it, color = Hero.Muted, fontSize = 13.sp) }
                Icon(Lucide.SquareArrowOutUpRight, null, Modifier.size(16.dp), tint = Hero.Muted)
            }
        },
    )
}

/** 用浏览器打开；手机上没有浏览器时什么也不做，不闪退 */
private fun open(context: Context, url: String) {
    runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
}
