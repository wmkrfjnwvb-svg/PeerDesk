package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class DesktopBoundsTest {
    @Test fun zoomPanToolbarAndImeClipVisibleDesktop() {
        val state = UiState(containerW = 400f, containerH = 800f, toolbarBottom = 100f,
            view = ViewState(zoom = 2f, panY = -130f))
        assertTrue(state.shownRect.top < 100f)
        assertFalse(state.hitsDesktop(200f, 99f))
        assertTrue(state.hitsDesktop(200f, 100f))
        assertTrue(state.copy(toolbarVisible = false).hitsDesktop(200f, 99f))
        assertFalse(state.hitsDesktop(200f, 500f))
        assertFalse(state.copy(imeShift = 100f).hitsDesktop(200f, 400f))
        assertFalse(state.copy(imeVisibleBottom = 250f).hitsDesktop(200f, 250f))
        assertFalse(state.hitsDesktop(400f, 300f))
        assertFalse(state.copy(view = ViewState()).hitsDesktop(100f, 200f))
    }

    @Test fun resizePreservesZoomAndTheRemotePointAtTheCenter() {
        val portrait = UiState(containerW = 390f, containerH = 844f, view = ViewState(5f, -192f, 55f))
        val landscape = portrait.inContainer(844f, 390f)
        val center = requireNotNull(toFraction(portrait.rect, 195f, 422f))
        val after = requireNotNull(toFraction(landscape.rect, 422f, 195f))
        assertEquals(portrait.view.zoom, landscape.view.zoom, 0.001f)
        assertEquals(center.first, after.first, 0.0001f)
        assertEquals(center.second, after.second, 0.0001f)
        val back = landscape.inContainer(390f, 844f)
        assertEquals(portrait.view.panX, back.view.panX, 0.001f)
        assertEquals(portrait.view.panY, back.view.panY, 0.001f)
    }

    @Test fun zeroSizeDuringRotationDoesNotResetTheViewport() {
        val state = UiState(containerW = 844f, containerH = 390f, view = ViewState(3f, 314f, -85f))
        assertEquals(state, state.inContainer(0f, 0f))
        assertEquals(state, state.inContainer(0f, 390f))
    }

    @Test fun resizeClampsToTheNewSafeAreaWhenTheOriginalFocusCannotBeKept() {
        val old = UiState(containerW = 844f, containerH = 390f,
            view = ViewState(2f, 180f, -120f), cutout = Edges(12f, 24f, 0f, 0f))
        val resized = old.inContainer(390f, 844f)
        assertEquals(12f, resized.view.panY, 0.001f)
        assertEquals(2f, resized.view.zoom, 0.001f)
        assertEquals(resized.view, clampState(resized.view, 390f, 844f, resized.aspect, resized.insets))
    }

    @Test fun buttonZoomRetainsTheTypingPointAndStaysWithinPinchLimits() {
        val original = UiState(containerW = 1600f, containerH = 900f,
            imeShift = 250f, imeVisibleBottom = 320f, inputPoint = .53f to .56f, view = ViewState(2f))
        val up = original.zoomStep(true)
        assertEquals(2.5f, up.view.zoom, .001f)
        fun target(state: UiState) = state.shownRect.let { rect ->
            val (x, y) = requireNotNull(state.inputPoint)
            (rect.left + rect.width * x) to (rect.top + rect.height * y)
        }
        assertEquals(target(original).first, target(up).first, .001f)
        assertEquals(target(original).second, target(up).second, .001f)
        val down = up.zoomStep(false)
        assertEquals(2f, down.view.zoom, .001f)
        assertEquals(target(original).first, target(down).first, .001f)
        assertEquals(target(original).second, target(down).second, .001f)
        var state = original.copy(imeVisibleBottom = null, imeShift = 0f)
        repeat(20) { state = state.zoomStep(true) }
        assertEquals(MAX_ZOOM, state.view.zoom, .001f)
        repeat(20) { state = state.zoomStep(false) }
        assertEquals(MIN_ZOOM, state.view.zoom, .001f)
    }
}
