package io.github.ilovebinglu.p2pcli

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import kotlinx.coroutines.flow.MutableStateFlow
import uniffi.p2pcli_mobile.NetCheck

/** 手机现在连的是什么网、上次网络诊断的结果；换了网要重新测 */
class NetWatcher(context: Context) {
    enum class Kind { WIFI, CELLULAR, OTHER, NONE }

    val kind = MutableStateFlow<Kind?>(null)
    /** 每换一次网加一（从一个 Wi-Fi 换到另一个也算） */
    val changes = MutableStateFlow(0)
    /** 这个网上测到的结果；换了网就清掉 */
    val result = MutableStateFlow<NetCheck?>(null)
    private var key: String? = null

    init {
        val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        // 没连着网时系统不会马上回调：先按没网算，有网的话回调紧跟着就来
        if (cm.activeNetwork == null) update("none", Kind.NONE)
        try {
            cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    val vpn = caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                    val kind = when {
                        caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> Kind.WIFI
                        caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> Kind.CELLULAR
                        else -> Kind.OTHER
                    }
                    update("$network $kind $vpn", kind)
                }

                override fun onLost(network: Network) = update("none", Kind.NONE)
            })
        } catch (_: Exception) {
            // 有的系统限制注册的个数：看不到换网，照样能手动测
        }
    }

    @Synchronized
    private fun update(k: String, now: Kind) {
        if (key == k) return
        if (key != null) {
            changes.value += 1
            result.value = null
        }
        key = k
        kind.value = now
    }
}
