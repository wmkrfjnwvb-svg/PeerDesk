package ai.peerdesk.app

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class MobileUpdateTest {
    private fun release(tag: String = "v0.10.0", name: String = "peerdesk-1ab2cde-android-arm64.apk") =
        JSONObject("""{"tag_name":"$tag","assets":[{"name":"$name","size":123,"state":"uploaded"}]}""")

    @Test fun onlyNewerStableVersionsWithAndroidAssetsCanBeOffered() {
        assertEquals(UpdateResult.Newer("v0.10.0"), compareRelease("0.9.7 (7654321)", release()))
        assertEquals(UpdateResult.Current, compareRelease("1.0.0", release()))
        assertEquals(UpdateResult.Current, compareRelease("0.10.0 (1ab2cde9)", release()))
        assertEquals(UpdateResult.Unknown, compareRelease("0.10.0 (aaaaaaa)", release()))
        assertEquals(UpdateResult.Unknown, compareRelease("dev", release()))
        assertEquals(UpdateResult.Unknown, compareRelease("0.9.0", release("nightly")))
    }

    @Test fun unpublishedDraftPreviewAndUnrelatedAssetsDoNotBecomeUpdates() {
        for (candidate in listOf(
            JSONObject(), release().put("draft", true), release().put("prerelease", true),
            release(name = "peerdesk-1ab2cde-macos.zip"), release(name = "unknown.apk"),
        )) assertEquals(UpdateResult.Unpublished, compareRelease("0.1.0", candidate))
    }
}
