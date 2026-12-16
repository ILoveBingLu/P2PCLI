package io.github.ilovebinglu.p2pcli

import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder

/**
 * 前台服务：连着电脑时一直开着，App 切到后台、锁屏也不被系统收掉，连接不断，Core 接着盯 AI 的状态。
 * 自己不干活，只负责挂着常驻通知；开、停、通知里显示什么都由 Core 管（见 Core 的“常驻连接、后台提醒”）。
 *
 * 类型用 connectedDevice：安卓的说明是“和外部设备的交互，需要蓝牙、NFC、IR、USB 或网络连接”，
 * 这里就是通过网络连着、操作用户自己的电脑。dataSync 是传完就结束的数据同步，安卓 15 起一天只能跑 6 小时，不合适
 */
class KeepAliveService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val core = (application as P2pApplication).core
        if (intent?.action == ACTION_DISCONNECT_ALL) {
            // 常驻通知上点了“断开全部”：断完没东西要保持了，服务跟着停
            core.disconnectAll()
            stopSelf()
            return START_NOT_STICKY
        }
        // startForegroundService 开起来的必须马上进前台，哪怕接着就停，不然系统会让 App 崩掉
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(AgentAlerts.ONGOING_ID, core.ongoingNotification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
            } else {
                startForeground(AgentAlerts.ONGOING_ID, core.ongoingNotification())
            }
        } catch (_: Exception) {
            // 安卓 12 起在后台开不了；等回到前台再开
            core.keepAliveStopped()
            stopSelf()
            return START_NOT_STICKY
        }
        if (!core.keepAliveStarted()) stopSelf()
        // 进程被杀了连接也没了，不用系统重开
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        (application as P2pApplication).core.keepAliveStopped()
        super.onDestroy()
    }

    companion object {
        const val ACTION_DISCONNECT_ALL = "io.github.ilovebinglu.p2pcli.DISCONNECT_ALL"
    }
}
