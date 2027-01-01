package de.mindoo.mindoodb

import java.time.Instant
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import uniffi.mindoodb_ffi.Mindoo

/**
 * Somebody who can read a document that not everybody can read. [id] is the name of a person, such as
 * `cn=Anna Smith/o=Acme`, or the key of a device.
 */
@Serializable data class Reader(val id: String, val label: String? = null, val isDevice: Boolean, val seesHistory: Boolean)
/**
 * Two people set the same field without knowing of each other. [field] is such as `rows[0].name`. In [values] the one that
 * the document shows comes first.
 */
@Serializable data class Conflict(val field: String, private val at: Long, val values: List<JsonElement>) {
    val date: Instant get() = Instant.ofEpochMilli(at)
}
/** A file whose words only the app can read; see [Database.readFiles]. */
@Serializable data class UnreadFile(val docId: String, @SerialName("attachmentId") val id: String, val fileName: String, val mimeType: String, val size: Long)

@Serializable internal data class DocumentRequest(
    val `do`: String, val id: String? = null, val fields: JsonObject? = null, val readers: List<String>? = null,
    val to: String? = null, val tenant: String? = null, val sameId: Boolean = false, val history: Boolean = false,
    val after: String? = null, val limit: Int? = null, val file: String? = null, val text: String? = null,
    val key: String? = null, val idPrefix: String? = null, val setup: RawSetup? = null, val query: JsonObject? = null, val since: String? = null,
    val kind: String? = null, val data: JsonElement? = null, val readersOf: String? = null, val withoutHistory: Boolean = false,
)
internal suspend inline fun <reified T> Mindoo.documents(database: String, request: DocumentRequest): T =
    inBackground { json.decodeFromString(documents(database, json.encodeToString(request))) }
