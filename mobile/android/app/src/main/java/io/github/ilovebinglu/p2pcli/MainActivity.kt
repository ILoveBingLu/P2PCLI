package io.github.ilovebinglu.p2pcli

import android.Manifest
import android.content.Intent
import android.os.Bundle
import android.graphics.Color
import android.os.Build
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import io.github.ilovebinglu.p2pcli.ui.HeroTheme
import io.github.ilovebinglu.p2pcli.ui.Root

class MainActivity : ComponentActivity() {
    /** 安卓 10 及以下：要了存储权限才能把收到的文件放进“下载”，给了就马上换过去 */
    private val askStorage = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) (application as P2pApplication).core.useDownloads()
    }

    /** 安卓 13 起发通知要权限：常驻通知、AI 提醒都靠它。Core 在第一次连上、设置里打开提醒时叫这里问 */
    private val askNotify = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val core = (application as P2pApplication).core
        if (granted) core.notificationsGranted()
        else if (core.aiAlerts.value) core.notices.tryEmit(t("没有通知权限，AI 停下来时没法提醒你。可以在系统设置里给 P2PCLI 打开通知"))
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // 状态栏、导航栏完全透明，不加系统的半透明遮罩：安全区透出的就是页面本来的底色，界面只是让开它
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isNavigationBarContrastEnforced = false
            window.isStatusBarContrastEnforced = false
        }
        val core = (application as P2pApplication).core
        if (savedInstanceState == null && !core.downloadsWritable()) {
            askStorage.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE)
        }
        setContent {
            HeroTheme { Root(core) }
        }
        if (savedInstanceState == null) openFromNotification(intent)
    }

    override fun onStart() {
        super.onStart()
        val core = (application as P2pApplication).core
        core.setForeground(true) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) askNotify.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    override fun onStop() {
        (application as P2pApplication).core.setForeground(false, null)
        super.onStop()
    }

    /** App 开着时点了通知：通知带着 SINGLE_TOP，送到这里，不新开一个 */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        openFromNotification(intent)
    }

    /** 点的是 AI 提醒或者常驻通知：进那个会话 */
    private fun openFromNotification(intent: Intent?) {
        val endpointId = intent?.getStringExtra(AgentAlerts.EXTRA_ENDPOINT) ?: return
        val sessionId = intent.getStringExtra(AgentAlerts.EXTRA_SESSION)
        // 用过就清掉，转屏、从最近任务回来不再跳一次
        intent.removeExtra(AgentAlerts.EXTRA_ENDPOINT)
        intent.removeExtra(AgentAlerts.EXTRA_SESSION)
        (application as P2pApplication).core.openFromNotification(endpointId, sessionId)
    }
}
