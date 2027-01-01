package ai.peerdesk.app

import java.text.Collator
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

internal data class DeviceGroup(val id: String, val name: String, val parent: String?)
internal enum class BookOrder(val title: Int) {
    Favorites(R.string.org_favorites_first), Name(R.string.book_name),
    Code(R.string.org_code), Recent(R.string.recent_devices),
}
internal enum class BookFilter(val title: Int, val os: PeerOs? = null) {
    All(R.string.device_all), Recent(R.string.recent_devices),
    Windows(R.string.org_windows, PeerOs.Windows), Mac(R.string.org_mac, PeerOs.MacOs),
    Linux(R.string.org_linux, PeerOs.Linux), Unknown(R.string.org_unknown, PeerOs.Unknown),
}

// Only group names travel with a saved device. IDs, order and history stay local.
internal data class DeviceOrganization(
    val groups: List<DeviceGroup> = emptyList(),
    val members: Map<String, String> = emptyMap(),
    val order: BookOrder = BookOrder.Favorites,
    val descending: Boolean = false,
) {
    fun group(id: String?) = groups.firstOrNull { it.id == id }

    fun path(id: String?): List<DeviceGroup> {
        val result = mutableListOf<DeviceGroup>()
        var next = group(id)
        while (next != null && result.size < MAX_DEPTH) {
            result.add(0, next)
            next = group(next.parent)
        }
        return result
    }

    fun fullName(id: String?) = path(id).joinToString(" / ") { it.name }

    fun ordered(): List<DeviceGroup> {
        val collator = Collator.getInstance()
        val children = groups.groupBy { it.parent }
        fun below(parent: String?): List<DeviceGroup> =
            children[parent].orEmpty().sortedWith(compareBy(collator) { it.name })
                .flatMap { listOf(it) + below(it.id) }
        return below(null)
    }

    fun validName(name: String, parent: String?, editing: String? = null): Boolean {
        val clean = name.trim()
        return (parent == null || group(parent) != null) && path(parent).size < MAX_DEPTH &&
            clean.codePointCount(0, clean.length) in 1..40 && clean.none { it.isISOControl() } &&
            groups.none { it.parent == parent && it.id != editing && it.name.equals(clean, true) }
    }

    fun create(name: String, parent: String? = null, id: String = UUID.randomUUID().toString()): DeviceOrganization {
        require(id.isNotBlank() && group(id) == null && validName(name, parent))
        return copy(groups = groups + DeviceGroup(id, name.trim(), parent))
    }

    fun rename(id: String, name: String): DeviceOrganization {
        val old = requireNotNull(group(id))
        require(validName(name, old.parent, id))
        return copy(groups = groups.map { if (it.id == id) it.copy(name = name.trim()) else it })
    }

    fun remove(id: String): DeviceOrganization {
        val old = group(id) ?: return this
        // Promote subgroups, keeping their devices. Disambiguate names already at the parent.
        val kept = groups.filter { it.id != id && it.parent != id }.toMutableList()
        for (child in groups.filter { it.parent == id }) {
            var title = child.name
            var counter = 2
            while (kept.any { it.parent == old.parent && it.name.equals(title, true) }) {
                val suffix = " (" + counter++ + ")"
                val length = minOf(child.name.codePointCount(0, child.name.length), 40 - suffix.length)
                title = child.name.substring(0, child.name.offsetByCodePoints(0, length)) + suffix
            }
            kept.add(child.copy(parent = old.parent, name = title))
        }
        return copy(groups = kept, members = members.filterValues { it != id })
    }

    fun move(code: String, id: String?): DeviceOrganization {
        require(id == null || group(id) != null)
        return copy(members = if (id == null) members - code else members + (code to id))
    }

    fun pathNames(code: String) = path(members[code]).map { it.name }

    fun applyPaths(devices: List<BookDevice>): DeviceOrganization {
        val nodes = groups.toMutableList()
        val ids = groups.associate { (it.parent to it.name) to it.id }.toMutableMap()
        val assigned = mutableMapOf<String, String>()
        for (entry in devices) {
            var parent: String? = null
            for (part in entry.group.orEmpty()) {
                parent = ids.getOrPut(parent to part) {
                    val node = DeviceGroup(UUID.randomUUID().toString(), part, parent)
                    nodes.add(node)
                    node.id
                }
            }
            if (parent != null) assigned[entry.code] = parent
        }
        return copy(groups = nodes, members = assigned)
    }

    fun retain(devices: List<BookDevice>): DeviceOrganization {
        val codes = devices.mapTo(mutableSetOf()) { it.code }
        return copy(members = members.filterKeys { it in codes })
    }

    // null selects every group, an empty ID selects ungrouped devices only.
    fun visible(devices: List<BookDevice>, selected: String?, filter: BookFilter, recent: List<RecentDevice>): List<BookDevice> {
        val history = recent.associateBy { it.code }
        val ranks = recent.mapIndexed { index, peer -> peer.code to index }.toMap()
        val rows = devices.filter { entry ->
            val assigned = members[entry.code]
            (selected == null || (selected.isEmpty() && assigned == null) ||
                path(assigned).any { it.id == selected }) && when (filter) {
                BookFilter.All -> true
                BookFilter.Recent -> entry.code in history
                else -> (history[entry.code]?.os ?: PeerOs.Unknown) == filter.os
            }
        }
        val comparator: Comparator<BookDevice> = when (order) {
            BookOrder.Favorites -> return rows.sortedByDescending { it.favorite }
            BookOrder.Name -> compareBy(Collator.getInstance()) { it.name }
            BookOrder.Code -> compareBy { it.code }
            BookOrder.Recent -> return rows.sortedBy {
                val rank = ranks[it.code]
                if (rank == null) Int.MAX_VALUE else if (descending) -rank else rank
            }
        }
        return rows.sortedWith((if (descending) comparator.reversed() else comparator).thenBy { it.code })
    }

    fun encode(): String = JSONObject().put("groups", JSONArray().apply {
        for (g in groups) put(JSONObject().put("id", g.id).put("name", g.name).put("parent", g.parent))
    }).put("members", JSONObject(members)).put("order", order.name).put("descending", descending).toString()

    companion object {
        const val MAX_DEPTH = 4

        fun decode(value: String?): DeviceOrganization = runCatching {
            val data = JSONObject(value ?: return DeviceOrganization())
            val array = data.getJSONArray("groups")
            val groups = List(array.length()) { index ->
                val g = array.getJSONObject(index)
                DeviceGroup(g.getString("id"), g.getString("name"), g.optString("parent").ifEmpty { null })
            }
            val layout = DeviceOrganization(groups, order = BookOrder.valueOf(data.getString("order")),
                descending = data.optBoolean("descending"))
            require(groups.map { it.id }.toSet().size == groups.size)
            require(groups.all { it.id.isNotBlank() && layout.validName(it.name, it.parent, it.id) })
            val members = data.getJSONObject("members")
            layout.copy(members = members.keys().asSequence().associateWith { members.getString(it) }
                .filterValues { layout.group(it) != null })
        }.getOrDefault(DeviceOrganization())
    }
}
