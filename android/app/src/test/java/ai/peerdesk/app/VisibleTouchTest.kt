package ai.peerdesk.app

import android.view.MotionEvent.*
import org.junit.Assert.*
import org.junit.Test

class VisibleTouchTest {
    private val router = TouchRouter().apply {
        acceptsDesktop = { x, y -> y >= 60 && x in 0f..100f }
    }
    private fun event(action: Int, y: Float) =
        router.route(action, 0, intArrayOf(1), floatArrayOf(50f), floatArrayOf(y))

    @Test fun outsideStartNeverBecomesAClick() {
        assertTrue(event(ACTION_DOWN, 59f).touches.isEmpty())
        assertTrue(event(ACTION_MOVE, 61f).moves.isEmpty())
        assertTrue(event(ACTION_UP, 61f).touches.isEmpty())
        assertEquals(TouchPhase.FIRST, event(ACTION_DOWN, 60f).touches.single().phase)
        assertEquals(TouchPhase.UP, event(ACTION_UP, 60f).touches.single().phase)
    }

    @Test fun leavingReleasesDragWithoutSynthesizingTap() {
        event(ACTION_DOWN, 60f)
        assertEquals(1, event(ACTION_MOVE, 50f).moves.size)
        assertEquals(TouchPhase.CANCEL, event(ACTION_UP, 50f).touches.single().phase)
    }

    @Test fun invalidSecondFingerCancelsPossibleTapButPinchCanCrossEdge() {
        fun second(y: Float) = router.route(ACTION_POINTER_DOWN, 1, intArrayOf(1,2),
            floatArrayOf(50f, 70f), floatArrayOf(90f, y))
        event(ACTION_DOWN, 90f)
        assertEquals(TouchPhase.CANCEL, second(30f).touches.single().phase)
        assertTrue(event(ACTION_UP, 90f).touches.isEmpty())
        event(ACTION_DOWN, 90f)
        assertEquals(TouchPhase.DOWN, second(60f).touches.single().phase)
        assertEquals(2, router.route(ACTION_MOVE, 0, intArrayOf(1,2), floatArrayOf(50f, 70f),
            floatArrayOf(100f, 45f)).moves.size)
    }

    @Test fun newOutsideGestureAlsoReleasesAnInterruptedDrag() {
        event(ACTION_DOWN, 90f)
        event(ACTION_MOVE, 85f)
        assertEquals(TouchPhase.CANCEL, event(ACTION_DOWN, 5f).touches.single().phase)
    }
}
