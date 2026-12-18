package ai.peerdesk.app

import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.test.isRoot
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.onLast
import java.io.File

/** 仅在隔离测试进程中渲染假数据。弹出菜单或对话框时截取前景窗口。 */
internal fun ComposeTestRule.saveUiShot(name: String) {
    require(name.matches(Regex("[a-zA-Z0-9_-]+")))
    waitForIdle()
    // Robolectric 下 PixelCopy 不会可靠地等到下一次硬件帧。直接绘制原生测试窗口。
    val root = onAllNodes(isRoot()).onLast().fetchSemanticsNode().root as ViewRootForTest
    val image = runOnIdle {
        val view = root.view.rootView
        Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888).also {
            view.draw(Canvas(it))
        }
    }
    val dir = File(System.getProperty("peerdesk.ui.dir") ?: "build/reports/peerdesk-ui")
    dir.mkdirs()
    File(dir, "$name.png").outputStream().use {
        check(image.compress(Bitmap.CompressFormat.PNG, 100, it))
    }
}
