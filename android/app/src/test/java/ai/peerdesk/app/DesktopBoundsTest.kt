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
}
