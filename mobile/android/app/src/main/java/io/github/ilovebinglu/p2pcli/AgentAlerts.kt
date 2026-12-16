package io.github.ilovebinglu.p2pcli

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.os.Build

/** 常驻通知上的一个 AI：哪台设备的哪个会话 */
data class BusyAgent(
    val endpointId: String,
    val sessionId: String,
    val agent: String,
    val device: String,
    /** 等确认时确认框里的问题 */
    val detail: String?,
)

/** 常驻通知要显示的：连着哪几台、在重连几台、哪些 AI 在干活、哪些在等确认 */
data class LiveState(
    val devices: List<String>,
    val reconnecting: Int,
    val working: List<BusyAgent>,
    val waiting: List<BusyAgent>,
)

/**
 * 通知：一条常驻的（前台服务用，连着几台、AI 在不在干活），和 AI 停下来时的提醒。
 * 安卓没有推送（国内用不了谷歌的），全靠 App 自己连着电脑、自己发本地通知，见 docs/push.md 第五节
 */
class AgentAlerts(private val context: Context) {
    private val nm = context.getSystemService(NotificationManager::class.java)

    /** 两个频道：常驻连接（安静）、AI 提醒（弹出来响一下）。名字跟着界面语言，每次发通知前重建一下 */
    fun ensureChannels() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_CONNECTION, t("保持连接"), NotificationManager.IMPORTANCE_LOW).apply {
                description = t("连着电脑时常驻在通知栏，切到后台也不断开")
                setShowBadge(false)
            },
        )
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_ALERTS, t("AI 提醒"), NotificationManager.IMPORTANCE_HIGH).apply {
                description = t("电脑上的 AI 等你确认、干完了的时候提醒你")
            },
        )
    }

    /**
     * 常驻通知。有 AI 在干活时显示进度，等确认时显示确认框的问题；
     * 安卓 16 起请求升成“实时进度”（状态栏上的小胶囊、锁屏上展开），旧系统就是普通的进度条
     */
    fun ongoing(s: LiveState): Notification {
        ensureChannels()
        val waiting = s.waiting.firstOrNull()
        val working = s.working.firstOrNull()
        val focus = waiting ?: working
        val title: String
        val text: String
        when {
            waiting != null -> {
                title = t("{{name}} 在等你确认", "name" to waiting.agent)
                text = waiting.detail?.takeIf { it.isNotBlank() } ?: waiting.device
            }
            working != null -> {
                title = t("{{name}} 干活中 · {{device}}", "name" to working.agent, "device" to working.device)
                text = if (s.working.size > 1) t("{{count}} 个 AI 在干活", "count" to s.working.size) else ""
            }
            s.devices.isEmpty() -> {
                title = t("正在重新连接…")
                text = t("连接断了，正在自动重连")
            }
            else -> {
                title = t("保持连接中 · {{count}} 台设备", "count" to s.devices.size)
                text = s.devices.joinToString(" · ")
            }
        }
        val b = builder(CHANNEL_CONNECTION)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            // 有 AI 在干活、等确认时，点通知直接打开那个会话
            .setContentIntent(openIntent(focus?.endpointId, focus?.sessionId, ONGOING_ID))
            .addAction(Notification.Action.Builder(null as Icon?, t("断开全部"), disconnectIntent()).build())
        if (text.isNotEmpty()) b.setContentText(text)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            @Suppress("DEPRECATION")
            b.setPriority(Notification.PRIORITY_LOW)
        }
        if (focus == null) {
            b.setCategory(Notification.CATEGORY_SERVICE)
            return b.build()
        }
        b.setCategory(if (waiting != null) Notification.CATEGORY_REMINDER else Notification.CATEGORY_PROGRESS)
        if (waiting != null) b.setColor(WAITING_COLOR)
        // 安卓 12 起前台服务的通知默认晚 10 秒才显示；有 AI 在干活时马上显示
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
            // 实时进度（Live Updates）：要常驻、有标题、不能上色（setColorized）、频道不能是最低级别；用户可以在系统设置里关掉
            b.setRequestPromotedOngoing(true)
            // 状态栏胶囊里的字，建议不超过 7 个字符
            b.setShortCriticalText(if (waiting != null) t("待确认") else t("干活中"))
            if (waiting != null) b.setStyle(Notification.BigTextStyle().bigText(text))
            else b.setStyle(Notification.ProgressStyle().setProgressIndeterminate(true))
        } else if (waiting != null) {
            b.setStyle(Notification.BigTextStyle().bigText(text))
        } else {
            b.setProgress(0, 0, true)
        }
        return b.build()
    }

    /** 更新常驻通知（前台服务开着时才调，不然会留下一条关不掉的） */
    fun showOngoing(s: LiveState) {
        nm.notify(ONGOING_ID, ongoing(s))
    }

    /** AI 停下来了：弹一条通知，点了打开那个会话。同一个会话只留最新的一条 */
    fun alert(key: String, title: String, body: String, endpointId: String, sessionId: String) {
        ensureChannels()
        val id = alertId(key)
        val b = builder(CHANNEL_ALERTS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(Notification.BigTextStyle().bigText(body))
            .setAutoCancel(true)
            .setShowWhen(true)
            .setWhen(System.currentTimeMillis())
            .setContentIntent(openIntent(endpointId, sessionId, id))
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            @Suppress("DEPRECATION")
            b.setPriority(Notification.PRIORITY_HIGH).setDefaults(Notification.DEFAULT_ALL)
        }
        nm.notify(id, b.build())
    }

    /** 收回某个会话的提醒（比如在电脑上已经点了确认） */
    fun cancel(key: String) = nm.cancel(alertId(key))

    @Suppress("DEPRECATION")
    private fun builder(channel: String): Notification.Builder =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) Notification.Builder(context, channel) else Notification.Builder(context)

    /** 打开 App；带了设备和会话就直接进那个会话（MainActivity 收到后交给 Core.openFromNotification） */
    private fun openIntent(endpointId: String?, sessionId: String?, code: Int): PendingIntent {
        val intent = Intent(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        if (endpointId != null) {
            intent.putExtra(EXTRA_ENDPOINT, endpointId)
            if (sessionId != null) intent.putExtra(EXTRA_SESSION, sessionId)
        }
        return PendingIntent.getActivity(context, code, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    }

    private fun disconnectIntent(): PendingIntent = PendingIntent.getService(
        context, 0,
        Intent(context, KeepAliveService::class.java).setAction(KeepAliveService.ACTION_DISCONNECT_ALL),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    /** 提醒的编号按会话算，避开常驻通知的 1 */
    private fun alertId(key: String) = 1000 + (key.hashCode() and 0xFFFFFF)

    companion object {
        const val ONGOING_ID = 1
        const val CHANNEL_CONNECTION = "connection"
        const val CHANNEL_ALERTS = "ai_alerts"
        const val EXTRA_ENDPOINT = "p2pcli.endpoint"
        const val EXTRA_SESSION = "p2pcli.session"
        /** 等确认时通知的强调色：和界面上的 Hero.Warning 一样 */
        private const val WAITING_COLOR = 0xFFF5A524.toInt()
    }
}
