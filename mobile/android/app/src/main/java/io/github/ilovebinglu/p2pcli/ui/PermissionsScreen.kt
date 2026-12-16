package io.github.ilovebinglu.p2pcli.ui

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.t

/** App 用到的一项系统权限现在开没开 */
enum class PermState {
    /** 已允许 */
    Granted,
    /** 没允许：点“允许”弹系统询问（第一次）或者去系统设置（拒绝过了） */
    Missing,
}

/** 一项权限：怎么叫、拿来干什么、现在开没开 */
data class Perm(val key: String, val icon: ImageVector, val title: String, val purpose: String, val state: PermState)

/**
 * App 用到、要用户点允许的权限：相机（扫码）、通知（AI 提醒，安卓 13 起要问）、
 * 后台不被省电杀掉（常驻连接）、存储（安卓 10 及更早，存到“下载”要它）。
 * 网络、Wi-Fi 状态、前台服务这些装上就有，不用列
 */
fun permissions(context: Context): List<Perm> = buildList {
    fun granted(p: String) = ContextCompat.checkSelfPermission(context, p) == PackageManager.PERMISSION_GRANTED
    fun state(ok: Boolean) = if (ok) PermState.Granted else PermState.Missing
    add(Perm(CAMERA, Lucide.Camera, t("相机"), t("扫电脑上显示的二维码，一下就连上。"), state(granted(Manifest.permission.CAMERA))))
    add(Perm(NOTIFY, Lucide.Bell, t("通知"), t("电脑上的 AI 等你确认、或者干完了时提醒你；连着电脑时通知栏有常驻通知。"),
        state(NotificationManagerCompat.from(context).areNotificationsEnabled())))
    val power = context.getSystemService(Context.POWER_SERVICE) as PowerManager
    add(Perm(BATTERY, Lucide.BatteryCharging, t("后台不受省电限制"), t("锁屏、切到后台时连接不被系统断开，AI 提醒能及时收到。"),
        state(power.isIgnoringBatteryOptimizations(context.packageName))))
    if (Build.VERSION.SDK_INT <= Build.VERSION_CODES.Q) {
        add(Perm(STORAGE, Lucide.HardDrive, t("存储"), t("把电脑发来的文件存进“下载”文件夹。"), state(granted(Manifest.permission.WRITE_EXTERNAL_STORAGE))))
    }
}

private const val CAMERA = "camera"
private const val NOTIFY = "notify"
private const val BATTERY = "battery"
private const val STORAGE = "storage"

/** 设置 → 权限：每项写清楚拿来干什么、开没开；没开的点一下，能弹询问就弹，问不了（拒绝过）就去系统设置 */
@Composable
fun PermissionsScreen(core: Core) {
    val context = LocalContext.current
    // 从系统设置、询问框回来时加一，重新读一遍
    var tick by remember { mutableIntStateOf(0) }
    val list = remember(tick) { permissions(context) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_RESUME) tick++ }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    val prefs = remember { context.getSharedPreferences("permissions", Context.MODE_PRIVATE) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { tick++ }

    fun request(permission: String) {
        val activity = context.findActivity()
        // 问过、而且系统不再给询问框（拒绝了不止一次，或者勾了不再询问）：只能去系统设置
        val asked = prefs.getBoolean(permission, false)
        if (asked && activity != null && !activity.shouldShowRequestPermissionRationale(permission)) {
            openAppSettings(context)
        } else {
            prefs.edit().putBoolean(permission, true).apply()
            ask.launch(permission)
        }
    }

    fun fix(p: Perm) {
        when (p.key) {
            CAMERA -> request(Manifest.permission.CAMERA)
            NOTIFY -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) request(Manifest.permission.POST_NOTIFICATIONS) else openNotificationSettings(context)
            BATTERY -> requestIgnoreBattery(context)
            STORAGE -> request(Manifest.permission.WRITE_EXTERNAL_STORAGE)
        }
    }

    Column(Modifier.fillMaxSize().background(Hero.Background).statusBarsPadding()) {
        NavBar(title = { NavTitle(t("权限")) }, onBack = { core.back() })
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 28.dp)) {
            item {
                Group {
                    list.forEachIndexed { i, p ->
                        if (i > 0) GroupDivider()
                        HeroRow(
                            onClick = if (p.state == PermState.Missing) ({ fix(p) }) else null,
                            leading = { Icon(p.icon, null, Modifier.size(22.dp), tint = Hero.Accent) },
                            title = {
                                RowTitle(p.title, modifier = Modifier.weight(1f, fill = false))
                                Chip(if (p.state == PermState.Granted) t("已允许") else t("未允许"), accent = p.state == PermState.Granted)
                            },
                            subtitle = { SubText(p.purpose, maxLines = 3) },
                            trailing = if (p.state == PermState.Missing) {
                                { HeroButton(t("去开启"), { fix(p) }, height = 34.dp) }
                            } else null,
                        )
                    }
                }
            }
            item {
                Text(
                    t("App 只能请你允许，不能自己关掉权限。要关哪一项，点下面的“打开系统设置”在里面关。"),
                    color = Hero.Muted, fontSize = 12.sp, modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 8.dp),
                )
            }
            item { Box(Modifier.padding(top = 16.dp)) {} }
            item {
                Group {
                    HeroRow(
                        onClick = { openAppSettings(context) },
                        leading = { Icon(Lucide.Settings, null, Modifier.size(22.dp), tint = Hero.Muted) },
                        title = { RowTitle(t("打开系统设置")) },
                    )
                }
            }
        }
    }
}

private fun Context.findActivity(): Activity? {
    var c: Context = this
    while (c is ContextWrapper) {
        if (c is Activity) return c
        c = c.baseContext
    }
    return null
}

/** 系统设置里 P2PCLI 这一页：所有权限都能在这里开关 */
fun openAppSettings(context: Context) {
    context.startActivity(
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
    )
}

private fun openNotificationSettings(context: Context) {
    val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
    runCatching { context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.onFailure { openAppSettings(context) }
}

/**
 * 请系统把本 App 放进“不受省电限制”：直接弹系统的确认框。有的厂商系统不认这个请求，就退到省电设置的列表页，
 * 再不行打开 App 设置页（各家手机的“自启动”“后台运行”开关也在那附近）
 */
@SuppressLint("BatteryLife")
private fun requestIgnoreBattery(context: Context) {
    val direct = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${context.packageName}"))
    val list = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
    for (intent in listOf(direct, list)) {
        if (runCatching { context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.isSuccess) return
    }
    openAppSettings(context)
}
