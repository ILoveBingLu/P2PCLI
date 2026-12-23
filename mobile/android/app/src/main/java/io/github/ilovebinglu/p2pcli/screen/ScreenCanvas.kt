package io.github.ilovebinglu.p2pcli.screen

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.SurfaceTexture
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.TextureView
import android.view.VelocityTracker
import android.view.ViewConfiguration
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import uniffi.p2pcli_mobile.ScreenCursorShape
import uniffi.p2pcli_mobile.ScreenInput
import uniffi.p2pcli_mobile.ScreenMouseButton
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/**
 * 画面、指针和手势，和 iOS 的 ScreenCanvas 一样。坐标都换成相对对方屏幕的 0~1 再发。
 *
 * - 触控板模式（默认）：一指滑动挪指针，点一下左键，两指点一下右键，长按后拖动是按住左键拖（选文字、拖窗口）。
 * - 直接点模式：点哪儿点哪儿，按住拖动就是拖，长按是右键。
 * - 两指上下左右拖是滚轮；两指捏合放大画面，放大后两指一起挪是平移，指针走到边上画面跟着走。
 *
 * 画面用 TextureView 显示：放大、平移只改一个变换矩阵，不用重建解码器。转屏、进出小窗时 View 尺寸变了，
 * [onSizeChanged] 重新按比例摆，坐标换算都从 [contentRect] 来，所以跟着对。
 * 这个 View 自己就是输入框：系统键盘（包括中文输入法）打的字从 [onCreateInputConnection] 拿，选好字才发。
 */
@SuppressLint("ViewConstructor")
class ScreenCanvas(context: Context, private val screen: RemoteScreen) : FrameLayout(context), TextureView.SurfaceTextureListener {
    private val density = resources.displayMetrics.density
    private val texture = TextureView(context)
    private var surface: Surface? = null

    /** 画面的像素尺寸（解码配置里的） */
    private var videoW = 16f
    private var videoH = 10f
    /** 放大倍数和平移（相对居中摆放） */
    private var zoom = 1f
    private var panX = 0f
    private var panY = 0f
    /** 键盘连同按键条的上沿（自己的坐标），它下面的画面被挡住了；键盘没弹出来是空 */
    private var coveredTop: Float? = null
    /** 没被键盘挡住的高度 */
    private val visibleHeight: Float get() = min(height.toFloat(), coveredTop ?: height.toFloat()).coerceAtLeast(1f)
    /** 指针在对方屏幕上的位置（0~1） */
    private var cursorX = 0.5
    private var cursorY = 0.5
    private var cursorVisible = true
    private var cursorShape: ScreenCursorShape? = null
    private var cursorBitmap: Bitmap? = null
    private val cursorPaint = Paint(Paint.FILTER_BITMAP_FLAG)
    /** 最近一次本机挪指针的时间：这之后一小会儿不信对方报回来的位置，免得指针往回跳 */
    private var lastLocalMove = 0L

    /** 指针现在在对方屏幕上的位置（0~1）：浮动鼠标键按在这里。没点过、对方也没报过时是画面中心 */
    val pointerX: Double get() = cursorX
    val pointerY: Double get() = cursorY
    /** 画面的像素尺寸，进小窗时按它定窗口比例 */
    val videoWidth: Int get() = videoW.toInt()
    val videoHeight: Int get() = videoH.toInt()

    init {
        setBackgroundColor(Color.BLACK)
        setWillNotDraw(false)
        isFocusable = true
        isFocusableInTouchMode = true
        texture.surfaceTextureListener = this
        texture.isOpaque = true
        addView(texture, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
    }

    // ---- 显示的地方 ----

    override fun onSurfaceTextureAvailable(st: SurfaceTexture, width: Int, height: Int) {
        val s = Surface(st)
        surface = s
        screen.decoder.setSurface(s)
        layoutContent()
    }

    override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, width: Int, height: Int) = layoutContent()

    override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
        // 等解码器放开这个 Surface 再释放，不然它还往已经没了的地方画
        val s = surface
        surface = null
        screen.decoder.setSurface(null) {
            s?.release()
            st.release()
        }
        return false
    }

    override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}

    // ---- 摆放 ----

    /** 画面按比例放进来，再按放大倍数和平移挪。弹出键盘时大小不变，只在没挡住的那一块里摆 */
    private fun contentRect(): RectF {
        val bw = width.toFloat()
        val bh = height.toFloat()
        if (bw <= 0 || bh <= 0 || videoW <= 0 || videoH <= 0) return RectF()
        val s = min(bw / videoW, bh / videoH) * zoom
        val w = videoW * s
        val h = videoH * s
        fun axis(size: Float, bound: Float, offset: Float): Float =
            if (size <= bound) (bound - size) / 2 else min(0f, max(bound - size, (bound - size) / 2 + offset))
        val x = axis(w, bw, panX)
        val y = axis(h, visibleHeight, panY)
        return RectF(x, y, x + w, y + h)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        clampPan()
        layoutContent()
    }

    /** TextureView 铺满，用矩阵把画面摆到 contentRect 上 */
    private fun layoutContent() {
        val r = contentRect()
        val w = width.toFloat()
        val h = height.toFloat()
        if (w > 0 && h > 0 && r.width() > 0) {
            val m = Matrix()
            m.setScale(r.width() / w, r.height() / h)
            m.postTranslate(r.left, r.top)
            texture.setTransform(m)
        }
        invalidate()
    }

    /** 平移量收在画面能盖住的范围里（缩小到比屏幕小时居中） */
    private fun clampPan() {
        val r = contentRect()
        panX = if (r.width() <= width) 0f else r.left - (width - r.width()) / 2
        panY = if (r.height() <= visibleHeight) 0f else r.top - (visibleHeight - r.height()) / 2
    }

    /**
     * 键盘弹出、收起、换高度：画面跟着往上抬、往下放（和微信的输入框一样）。键盘的动画每一帧都会调，所以这里不用再做动画。
     * 露出来的地方放不下整个画面时，保证指针（一般就是要打字的地方）看得见；挪指针时画面接着跟。
     * windowY 是键盘连同按键条的上沿，窗口坐标；收起了传空
     */
    fun setKeyboardTop(windowY: Float?) {
        val top = windowY?.let {
            getLocationInWindow(location)
            it - location[1]
        }
        if (top == coveredTop) return
        val before = contentRect()
        val oldHeight = visibleHeight
        coveredTop = top
        val y = before.top - (oldHeight - visibleHeight)
        panY = y - (visibleHeight - before.height()) / 2
        clampPan()
        if (top != null) revealCursor()
        layoutContent()
    }

    fun setVideoSize(w: Int, h: Int) {
        videoW = w.toFloat()
        videoH = h.toFloat()
        clampPan()
        layoutContent()
    }

    private fun normX(x: Float): Double {
        val r = contentRect()
        return if (r.width() <= 0) 0.5 else ((x - r.left) / r.width()).toDouble().coerceIn(0.0, 1.0)
    }

    private fun normY(y: Float): Double {
        val r = contentRect()
        return if (r.height() <= 0) 0.5 else ((y - r.top) / r.height()).toDouble().coerceIn(0.0, 1.0)
    }

    // ---- 指针 ----

    fun setCursorShape(s: ScreenCursorShape) {
        val w = s.width.toInt()
        val h = s.height.toInt()
        if (w <= 0 || h <= 0 || s.rgba.size < w * h * 4) return
        // RGBA（不预乘）→ ARGB
        val px = IntArray(w * h)
        for (i in px.indices) {
            val o = i * 4
            val r = s.rgba[o].toInt() and 0xff
            val g = s.rgba[o + 1].toInt() and 0xff
            val b = s.rgba[o + 2].toInt() and 0xff
            val a = s.rgba[o + 3].toInt() and 0xff
            px[i] = (a shl 24) or (r shl 16) or (g shl 8) or b
        }
        cursorShape = s
        cursorBitmap = Bitmap.createBitmap(px, w, h, Bitmap.Config.ARGB_8888)
        invalidate()
    }

    fun remoteCursor(x: Double, y: Double, visible: Boolean) {
        cursorVisible = visible
        if (System.currentTimeMillis() - lastLocalMove > 400) {
            cursorX = x
            cursorY = y
        }
        invalidate()
    }

    /** 指针图案按对方屏幕上的大小缩放，太小了手机上看不清，至少 20dp 高 */
    override fun dispatchDraw(canvas: Canvas) {
        super.dispatchDraw(canvas)
        val s = cursorShape ?: return
        val bmp = cursorBitmap ?: return
        if (!cursorVisible) return
        val r = contentRect()
        val screenWidth = screen.started?.displays?.firstOrNull { it.id == screen.display }?.width?.toFloat() ?: videoW
        var scale = if (screenWidth > 0) r.width() / screenWidth else 1f
        scale = max(scale, 20 * density / max(1f, s.height.toFloat()))
        val px = r.left + cursorX.toFloat() * r.width()
        val py = r.top + cursorY.toFloat() * r.height()
        val left = px - s.hotX.toFloat() * scale
        val top = py - s.hotY.toFloat() * scale
        canvas.drawBitmap(bmp, null, RectF(left, top, left + bmp.width * scale, top + bmp.height * scale), cursorPaint)
    }

    /** 本机挪了指针：画上、发过去；放大时画面跟着指针走 */
    private fun moveCursor(x: Double, y: Double) {
        cursorX = x.coerceIn(0.0, 1.0)
        cursorY = y.coerceIn(0.0, 1.0)
        lastLocalMove = System.currentTimeMillis()
        screen.send(ScreenInput.Move(cursorX, cursorY))
        if (zoom > 1.01f || contentRect().height() > visibleHeight + 1) follow()
        invalidate()
    }

    /** 放大（或键盘挡住一截）时指针靠近边上，画面往那边挪 */
    private fun follow() {
        if (revealCursor()) layoutContent()
    }

    /** 平移到指针看得见的地方；本来就看得见返回假 */
    private fun revealCursor(): Boolean {
        val r = contentRect()
        val px = r.left + cursorX.toFloat() * r.width()
        val py = r.top + cursorY.toFloat() * r.height()
        val margin = 60 * density
        // 横屏弹着键盘时露出来的只有一小条，上下的边距跟着收窄
        val marginY = min(margin, visibleHeight / 3)
        var dx = 0f
        var dy = 0f
        if (px < margin) dx = margin - px else if (px > width - margin) dx = width - margin - px
        if (py < marginY) dy = marginY - py else if (py > visibleHeight - marginY) dy = visibleHeight - marginY - py
        if (dx == 0f && dy == 0f) return false
        panX += dx
        panY += dy
        clampPan()
        return true
    }

    // ---- 手势 ----

    private enum class TwoFinger { UNDECIDED, ZOOM, SCROLL }

    private val slop = ViewConfiguration.get(context).scaledTouchSlop.toFloat()
    private val longPressMs = 350L
    private val tapMs = ViewConfiguration.getTapTimeout().toLong() + 150
    private var velocity: VelocityTracker? = null
    private var downTime = 0L
    private var downX = 0f
    private var downY = 0f
    private var lastX = 0f
    private var lastY = 0f
    /** 这一下最多有几根手指 */
    private var maxPointers = 1
    private var moved = false
    private var longPressed = false
    private var dragging = false
    private var twoFinger = TwoFinger.UNDECIDED
    private var startSpan = 1f
    private var startZoom = 1f
    private var lastCx = 0f
    private var lastCy = 0f
    private var startCx = 0f
    private var startCy = 0f

    private val longPress = Runnable {
        // 浮动鼠标键按着时不长按：长按会自己按下、松开左键（或点右键），把那个键按着的状态搅乱
        if (maxPointers != 1 || moved || !screen.canInput || screen.mouseHeld) return@Runnable
        longPressed = true
        performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
        if (screen.mode == PointerMode.TOUCH) {
            // 直接点：长按是右键
            val x = normX(downX)
            val y = normY(downY)
            cursorX = x
            cursorY = y
            lastLocalMove = System.currentTimeMillis()
            invalidate()
            screen.click(ScreenMouseButton.RIGHT, x, y)
        } else {
            // 触控板：按住左键，接着挪手指就是拖
            dragging = true
            screen.dragBegan(cursorX, cursorY)
        }
    }

    // ---- 浮在画面上的按钮 ----

    /**
     * 浮动鼠标键、按键映射这些 Compose 按钮在窗口里的位置。
     * Compose 交给这个 View 的触摸事件是整条 MotionEvent，按在那些按钮上的手指也在里面（比如左手按住左键、右手在画面上滑），
     * 不去掉的话会被当成两指手势。按下时落在这些地方的手指，画面手势不认。
     */
    private val overlays = HashMap<Any, RectF>()
    private val location = IntArray(2)
    /** 归画面手势管的手指（pointer id） */
    private val ownPointers = mutableSetOf<Int>()

    fun setOverlay(key: Any, rect: RectF?) {
        if (rect == null) overlays.remove(key) else overlays[key] = rect
    }

    private fun onOverlay(x: Float, y: Float): Boolean {
        if (overlays.isEmpty()) return false
        getLocationInWindow(location)
        val wx = x + location[0]
        val wy = y + location[1]
        return overlays.values.any { it.contains(wx, wy) }
    }

    /** 只留归画面管的手指；全是按钮上的手指、和画面无关时返回 null */
    private fun ownTouches(e: MotionEvent): MotionEvent? {
        val index = e.actionIndex
        val id = e.getPointerId(index)
        var action = e.actionMasked
        var leaving = -1
        when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                if (action == MotionEvent.ACTION_DOWN) ownPointers.clear()
                if (onOverlay(e.getX(index), e.getY(index))) return null
                ownPointers.add(id)
                action = if (ownPointers.size == 1) MotionEvent.ACTION_DOWN else MotionEvent.ACTION_POINTER_DOWN
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                if (id !in ownPointers) {
                    if (action == MotionEvent.ACTION_UP) ownPointers.clear()
                    return null
                }
                action = if (ownPointers.size == 1) MotionEvent.ACTION_UP else MotionEvent.ACTION_POINTER_UP
                leaving = id
            }
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_CANCEL -> if (ownPointers.isEmpty()) return null
            else -> return null
        }
        val keep = (0 until e.pointerCount).filter { e.getPointerId(it) in ownPointers }
        if (leaving >= 0) ownPointers.remove(leaving)
        if (e.actionMasked == MotionEvent.ACTION_UP || e.actionMasked == MotionEvent.ACTION_CANCEL) ownPointers.clear()
        if (keep.isEmpty()) return null
        // 没有要去掉的手指：原样用（保留历史点，速度算得准）
        if (keep.size == e.pointerCount && action == e.actionMasked) return e
        val props = Array(keep.size) { MotionEvent.PointerProperties().also { p -> e.getPointerProperties(keep[it], p) } }
        val coords = Array(keep.size) { MotionEvent.PointerCoords().also { c -> e.getPointerCoords(keep[it], c) } }
        val masked = if (action == MotionEvent.ACTION_POINTER_DOWN || action == MotionEvent.ACTION_POINTER_UP) {
            val i = keep.indexOfFirst { e.getPointerId(it) == id }.coerceAtLeast(0)
            action or (i shl MotionEvent.ACTION_POINTER_INDEX_SHIFT)
        } else {
            action
        }
        return MotionEvent.obtain(
            e.downTime, e.eventTime, masked, keep.size, props, coords,
            e.metaState, e.buttonState, e.xPrecision, e.yPrecision, e.deviceId, e.edgeFlags, e.source, e.flags,
        )
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        val own = ownTouches(e) ?: return true
        try {
            handleTouch(own)
        } finally {
            if (own !== e) own.recycle()
        }
        return true
    }

    private fun handleTouch(e: MotionEvent) {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                velocity?.recycle()
                velocity = VelocityTracker.obtain().apply { addMovement(e) }
                downTime = e.eventTime
                downX = e.x
                downY = e.y
                lastX = e.x
                lastY = e.y
                maxPointers = 1
                moved = false
                longPressed = false
                dragging = false
                twoFinger = TwoFinger.UNDECIDED
                postDelayed(longPress, longPressMs)
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                removeCallbacks(longPress)
                maxPointers = max(maxPointers, e.pointerCount)
                if (dragging) {
                    dragging = false
                    screen.dragEnded(cursorX, cursorY)
                }
                if (e.pointerCount == 2) {
                    startSpan = max(1f, span(e))
                    startZoom = zoom
                    startCx = centerX(e)
                    startCy = centerY(e)
                    lastCx = startCx
                    lastCy = startCy
                }
            }
            MotionEvent.ACTION_MOVE -> {
                velocity?.addMovement(e)
                if (maxPointers >= 2) {
                    if (e.pointerCount >= 2) twoFingerMove(e)
                } else {
                    oneFingerMove(e)
                }
            }
            MotionEvent.ACTION_UP -> {
                removeCallbacks(longPress)
                val quick = e.eventTime - downTime < tapMs
                when {
                    dragging -> {
                        val x = if (screen.mode == PointerMode.TOUCH) normX(e.x) else cursorX
                        val y = if (screen.mode == PointerMode.TOUCH) normY(e.y) else cursorY
                        screen.dragEnded(x, y)
                    }
                    maxPointers == 1 && !moved && !longPressed && quick -> tap(e.x, e.y)
                    maxPointers == 2 && twoFinger == TwoFinger.UNDECIDED && quick -> {
                        val x = if (screen.mode == PointerMode.TOUCH) normX(startCx) else cursorX
                        val y = if (screen.mode == PointerMode.TOUCH) normY(startCy) else cursorY
                        screen.click(ScreenMouseButton.RIGHT, x, y)
                    }
                }
                dragging = false
                velocity?.recycle()
                velocity = null
            }
            MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(longPress)
                if (dragging) screen.dragEnded(cursorX, cursorY)
                dragging = false
                velocity?.recycle()
                velocity = null
            }
        }
    }

    private fun tap(x: Float, y: Float) {
        // 仅观看、不能操作：点了也不发，指针也别在本机这边乱动
        if (!screen.canInput) return
        // 浮动鼠标键按着：点一下只当挪指针，不再自己点（会把按着的键松开）
        if (screen.mouseHeld) {
            if (screen.mode == PointerMode.TOUCH) moveCursor(normX(x), normY(y))
            return
        }
        if (screen.mode == PointerMode.TOUCH) {
            cursorX = normX(x)
            cursorY = normY(y)
            lastLocalMove = System.currentTimeMillis()
            invalidate()
        }
        screen.click(ScreenMouseButton.LEFT, cursorX, cursorY)
    }

    private fun oneFingerMove(e: MotionEvent) {
        val dx = e.x - lastX
        val dy = e.y - lastY
        if (!moved) {
            if (hypot(e.x - downX, e.y - downY) < slop) return
            moved = true
            removeCallbacks(longPress)
            if (screen.mode == PointerMode.TOUCH && !longPressed && screen.canInput && !screen.mouseHeld) {
                // 直接点：从按下的地方开始拖（浮动鼠标键已经按着时只挪指针，由那个键管按下松开）
                dragging = true
                cursorX = normX(downX)
                cursorY = normY(downY)
                screen.dragBegan(cursorX, cursorY)
            }
        }
        lastX = e.x
        lastY = e.y
        if (!screen.canInput) return
        if (screen.mode == PointerMode.TOUCH) {
            if (dragging || screen.mouseHeld) moveCursor(normX(e.x), normY(e.y))
            return
        }
        // 触控板：手指挪多少，指针挪多少（快的时候多挪一点）；按没放大时的画面算，放大以后挪得慢一点、更细
        val r = contentRect()
        if (r.width() <= 0) return
        var accel = 1f
        if (!dragging) {
            velocity?.computeCurrentVelocity(1000)
            val speed = hypot(velocity?.xVelocity ?: 0f, velocity?.yVelocity ?: 0f) / density
            accel = 1 + min(1.5f, speed / 1200)
        }
        val base = r.width() / zoom
        val k = accel * 1.4f / base / max(1f, zoom * 0.7f)
        moveCursor(cursorX + dx * k, cursorY + dy * k * (r.width() / r.height()))
    }

    private fun twoFingerMove(e: MotionEvent) {
        val cx = centerX(e)
        val cy = centerY(e)
        val sp = span(e)
        if (twoFinger == TwoFinger.UNDECIDED) {
            if (abs(sp / startSpan - 1) > 0.08f) twoFinger = TwoFinger.ZOOM
            else if (hypot(cx - startCx, cy - startCy) > 12 * density) twoFinger = TwoFinger.SCROLL
            else return
        }
        val dx = cx - lastCx
        val dy = cy - lastCy
        lastCx = cx
        lastCy = cy
        if (twoFinger == TwoFinger.ZOOM) {
            // 以两指中间为中心缩放，两指一起挪是平移
            val before = contentRect()
            val ax = (cx - dx - before.left) / max(1f, before.width())
            val ay = (cy - dy - before.top) / max(1f, before.height())
            zoom = (startZoom * sp / startSpan).coerceIn(1f, 5f)
            panX = 0f
            panY = 0f
            val r = contentRect()
            panX = cx - ax * r.width() - r.left
            panY = cy - ay * r.height() - r.top
            clampPan()
            layoutContent()
            return
        }
        // 自然滚动：手指往上推，内容往下滚
        val k = 2.5 / density
        val x = if (screen.mode == PointerMode.TOUCH) normX(cx) else cursorX
        val y = if (screen.mode == PointerMode.TOUCH) normY(cy) else cursorY
        screen.send(ScreenInput.Wheel(-dx * k, -dy * k, x, y))
    }

    private fun centerX(e: MotionEvent) = (e.getX(0) + e.getX(1)) / 2
    private fun centerY(e: MotionEvent) = (e.getY(0) + e.getY(1)) / 2
    private fun span(e: MotionEvent) = hypot(e.getX(0) - e.getX(1), e.getY(0) - e.getY(1))

    // ---- 键盘 ----

    private val imm get() = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager

    fun showKeyboard() {
        requestFocus()
        imm.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
    }

    fun hideKeyboard() {
        imm.hideSoftInputFromWindow(windowToken, 0)
    }

    override fun onCheckIsTextEditor() = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        // 普通文字框（中文输入法、语音输入都能用），不要联想、自动更正，也不要全屏的输入界面
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_ACTION_NONE
        outAttrs.initialSelStart = 0
        outAttrs.initialSelEnd = 0
        return object : BaseInputConnection(this, true) {
            /**
             * 已经同步发给被控端的文字。
             * 输入/语音过程中绝不调用 editable.clear()（清掉文本和 Selection 会让键盘的语音输入立刻中断），
             * 而是保留 editable 让输入法连续追加、修正，再和 synced 做增量对比发退格 + 新字。
             */
            private var synced = ""
            private var batchDepth = 0
            /** 删除超出本地 editable 开头时，还要补发给被控端的退格次数 */
            private var extraBackspaces = 0
            private var lastSelStart = 0
            private var lastSelEnd = 0
            private var lastCompStart = -1
            private var lastCompEnd = -1

            private fun reportSelection(ed: Editable, cs: Int, ce: Int) {
                val ss = Selection.getSelectionStart(ed)
                val se = Selection.getSelectionEnd(ed)
                if (ss != lastSelStart || se != lastSelEnd || cs != lastCompStart || ce != lastCompEnd) {
                    lastSelStart = ss
                    lastSelEnd = se
                    lastCompStart = cs
                    lastCompEnd = ce
                    imm.updateSelection(this@ScreenCanvas, ss, se, cs, ce)
                }
            }

            private fun sync() {
                val ed = editable ?: return
                val cs = getComposingSpanStart(ed)
                val ce = getComposingSpanEnd(ed)
                reportSelection(ed, cs, ce)
                val target = if (cs >= 0 && ce > cs) {
                    val before = ed.subSequence(0, cs.coerceAtMost(ed.length)).toString()
                    // 还在末尾拼字、或输入法只是把已发出的末尾回标成候选：先不动已发出的字，避免闪烁
                    if (synced.startsWith(before) && extraBackspaces == 0) return
                    before
                } else {
                    ed.toString()
                }
                val (deletes, added) = diffText(synced, target)
                val totalDeletes = deletes + extraBackspaces
                extraBackspaces = 0
                synced = target
                if (totalDeletes > 0) {
                    // 纯删除带上粘住的修饰键（支持 Ctrl/Alt+退格）；语音纠错替换不消耗修饰键
                    repeat(totalDeletes) { screen.tapKey("Backspace", useModifiers = added.isEmpty()) }
                }
                if (added.isNotEmpty()) sendText(added)
            }

            override fun beginBatchEdit(): Boolean {
                batchDepth++
                return super.beginBatchEdit()
            }

            override fun endBatchEdit(): Boolean {
                val res = super.endBatchEdit()
                if (batchDepth > 0) batchDepth--
                if (batchDepth == 0) sync()
                return res
            }

            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                val ok = super.commitText(text, newCursorPosition)
                if (batchDepth == 0) sync()
                return ok
            }

            override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
                val ok = super.setComposingText(text, newCursorPosition)
                if (batchDepth == 0) sync()
                return ok
            }

            override fun setComposingRegion(start: Int, end: Int): Boolean {
                val ok = super.setComposingRegion(start, end)
                if (batchDepth == 0) sync()
                return ok
            }

            override fun finishComposingText(): Boolean {
                val ok = super.finishComposingText()
                if (batchDepth == 0) sync()
                return ok
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                val ed = editable
                if (ed != null && beforeLength > 0) {
                    val ss = Selection.getSelectionStart(ed).coerceAtLeast(0)
                    val se = Selection.getSelectionEnd(ed).coerceAtLeast(0)
                    val avail = min(ss, se)
                    if (beforeLength > avail) extraBackspaces += beforeLength - avail
                }
                val ok = super.deleteSurroundingText(beforeLength, afterLength)
                if (batchDepth == 0) sync()
                return ok
            }

            override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
                val ed = editable
                if (ed != null && beforeLength > 0) {
                    val ss = Selection.getSelectionStart(ed).coerceAtLeast(0)
                    val se = Selection.getSelectionEnd(ed).coerceAtLeast(0)
                    val avail = Character.codePointCount(ed, 0, min(ss, se))
                    if (beforeLength > avail) extraBackspaces += beforeLength - avail
                }
                val ok = super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
                if (batchDepth == 0) sync()
                return ok
            }

            override fun sendKeyEvent(event: KeyEvent): Boolean {
                if (event.action == KeyEvent.ACTION_DOWN) {
                    // 软键盘退格走 sendKeyEvent 时，顺带删本地 editable 保持和被控端一致
                    val ed = editable
                    if (event.keyCode == KeyEvent.KEYCODE_DEL && !event.isCtrlPressed && !event.isAltPressed && !event.isMetaPressed && ed != null) {
                        val ss = Selection.getSelectionStart(ed).coerceAtLeast(0)
                        val se = Selection.getSelectionEnd(ed).coerceAtLeast(0)
                        if (ss != se) {
                            commitText("", 1)
                            return true
                        }
                        if (ss > 0) {
                            deleteSurroundingTextInCodePoints(1, 0)
                            return true
                        }
                    }
                    onKeyDown(event.keyCode, event)
                }
                return true
            }

            override fun performEditorAction(actionCode: Int): Boolean {
                screen.tapKey("Enter")
                return true
            }
        }
    }

    /** 计算从 old 变成 new 需要删几个字（按 Unicode 码点计，emoji 算 1 个）再补发哪段文字 */
    private fun diffText(old: String, new: String): Pair<Int, String> {
        var i = 0
        val limit = min(old.length, new.length)
        while (i < limit) {
            val cp1 = Character.codePointAt(old, i)
            val cp2 = Character.codePointAt(new, i)
            if (cp1 != cp2) break
            i += Character.charCount(cp1)
        }
        val deletes = Character.codePointCount(old, i, old.length)
        return deletes to new.substring(i)
    }

    /** 输入法给的一段字：换行单独按回车，其余整段打过去 */
    private fun sendText(text: String) {
        val parts = text.split('\n')
        parts.forEachIndexed { i, part ->
            if (part.isNotEmpty()) screen.typeText(part)
            if (i < parts.size - 1) screen.tapKey("Enter")
        }
    }

    // ---- 实体键盘、输入法发的按键 ----

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        // 返回、音量这些交给系统
        if (event.isSystem && keyCode != KeyEvent.KEYCODE_ENTER) return super.onKeyDown(keyCode, event)
        val mods = buildList {
            if (event.isCtrlPressed) add("ControlLeft")
            if (event.isAltPressed) add("AltLeft")
            if (event.isMetaPressed) add("MetaLeft")
            if (event.isShiftPressed) add("ShiftLeft")
        }
        val code = KEY_CODES[keyCode]
        val ch = event.unicodeChar
        // 没按 Ctrl、Alt、⌘ 的可见字：当文字打，大小写、符号跟着手机这边的键盘布局
        if (!event.isCtrlPressed && !event.isAltPressed && !event.isMetaPressed && ch != 0 && !Character.isISOControl(ch)) {
            screen.typeText(String(Character.toChars(ch)))
            return true
        }
        if (code != null) {
            screen.tapKey(code, mods)
            return true
        }
        return super.onKeyDown(keyCode, event)
    }

    companion object {
        /** 安卓按键码 → 浏览器 KeyboardEvent.code */
        private val KEY_CODES: Map<Int, String> = buildMap {
            for (i in 0 until 26) put(KeyEvent.KEYCODE_A + i, "Key${'A' + i}")
            for (i in 0 until 10) put(KeyEvent.KEYCODE_0 + i, "Digit$i")
            for (i in 1..12) put(KeyEvent.KEYCODE_F1 + i - 1, "F$i")
            put(KeyEvent.KEYCODE_ENTER, "Enter")
            put(KeyEvent.KEYCODE_NUMPAD_ENTER, "Enter")
            put(KeyEvent.KEYCODE_DEL, "Backspace")
            put(KeyEvent.KEYCODE_FORWARD_DEL, "Delete")
            put(KeyEvent.KEYCODE_TAB, "Tab")
            put(KeyEvent.KEYCODE_ESCAPE, "Escape")
            put(KeyEvent.KEYCODE_SPACE, "Space")
            put(KeyEvent.KEYCODE_DPAD_LEFT, "ArrowLeft")
            put(KeyEvent.KEYCODE_DPAD_RIGHT, "ArrowRight")
            put(KeyEvent.KEYCODE_DPAD_UP, "ArrowUp")
            put(KeyEvent.KEYCODE_DPAD_DOWN, "ArrowDown")
            put(KeyEvent.KEYCODE_MOVE_HOME, "Home")
            put(KeyEvent.KEYCODE_MOVE_END, "End")
            put(KeyEvent.KEYCODE_PAGE_UP, "PageUp")
            put(KeyEvent.KEYCODE_PAGE_DOWN, "PageDown")
            put(KeyEvent.KEYCODE_MINUS, "Minus")
            put(KeyEvent.KEYCODE_EQUALS, "Equal")
            put(KeyEvent.KEYCODE_LEFT_BRACKET, "BracketLeft")
            put(KeyEvent.KEYCODE_RIGHT_BRACKET, "BracketRight")
            put(KeyEvent.KEYCODE_BACKSLASH, "Backslash")
            put(KeyEvent.KEYCODE_SEMICOLON, "Semicolon")
            put(KeyEvent.KEYCODE_APOSTROPHE, "Quote")
            put(KeyEvent.KEYCODE_COMMA, "Comma")
            put(KeyEvent.KEYCODE_PERIOD, "Period")
            put(KeyEvent.KEYCODE_SLASH, "Slash")
            put(KeyEvent.KEYCODE_GRAVE, "Backquote")
        }
    }
}
