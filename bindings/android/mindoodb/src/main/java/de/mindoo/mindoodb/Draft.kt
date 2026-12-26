package de.mindoo.mindoodb

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import java.time.Instant

/**
 * Changes that stay on this device until somebody has looked at them. Its databases show the live documents
 * with those changes, and work like any other one.
 *
 * ```
 * val draft = team.createDraft("New prices")
 * draft["products"].update(id, fieldsOf("price" to 12))
 * draft.changes().forEach { println("${it.name} ${it.changed}") }
 * draft.commit()      // or discard()
 * ```
 */
class Draft internal constructor(private val core: uniffi.mindoodb_ffi.Mindoo, private val info: DraftInfo) {
    val id: String get() = info.id
    val label: String? get() = info.label
    val created: Instant get() = Instant.ofEpochMilli(info.createdAt)

    operator fun get(database: String) = Database(core, "draft:$id/$database")

    /** What it changed, by database. */
    suspend fun changes(database: String? = null): List<DraftChanges> = inBackground { json.decodeFromString(core.draftChanges(id, database)) }
    /** The fields of a document that differ from the live one. */
    suspend fun difference(database: String, document: String): DraftDifference =
        inBackground { json.decodeFromString(core.draftDiff(id, database, document)) }
    /**
     * Moves the changes into the live databases: all, those of a database or of some documents in it. The next
     * sync sends them. Returns whether nothing is left, and with that the draft has ended.
     */
    suspend fun commit(database: String? = null, documents: List<String>? = null): Boolean =
        inBackground { json.decodeFromString<Committed>(core.commitDraft(id, database, documents)).finished }
    /** Drops the changes. Without a database the draft ends. */
    suspend fun discard(database: String? = null, documents: List<String>? = null) = inBackground { core.discardDraft(id, database, documents) }
}
@Serializable internal data class DraftInfo(val id: String, val label: String? = null, val createdAt: Long)
@Serializable internal data class Committed(val finished: Boolean)
/** [kind] is `created`, `changed` or `deleted`. */
@Serializable data class DraftDocument(val docId: String, val kind: String)
@Serializable data class DraftChanges(private val dbId: String, val docs: List<DraftDocument>, val created: Int, val changed: Int, val deleted: Int) {
    val name: String get() = dbId
}
/** Null where there is no such field. */
@Serializable data class DraftField(val field: String, val before: JsonElement? = null, val after: JsonElement? = null)
/** [kind] is `created`, `changed`, `deleted` or `unchanged`. */
@Serializable data class DraftDifference(val kind: String, val fields: List<DraftField>)
