package io.github.ilovebinglu.p2pcli

import android.Manifest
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
    }
}
