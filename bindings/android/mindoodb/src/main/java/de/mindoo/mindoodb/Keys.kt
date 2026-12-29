package de.mindoo.mindoodb

import kotlinx.serialization.Serializable
import uniffi.mindoodb_ffi.Mindoo

/** Documents that are created with it can only be read by these people. */
@Serializable data class NamedKey(
    val id: String,
    val title: String,
    val comment: String? = null,
    /** Who has it. */
    val people: List<String>,
    /** Whether this device has it. */
    val isHere: Boolean,
)

/**
 * Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a whole
 * database, or for single documents. Only administrators can make them.
 *
 * ```
 * team.keys.create("board", "The board", people = listOf("Ben Miller/Acme"))
 * team["decisions"].create(fieldsOf("title" to "New office"), key = "board")
 * team.sync("decisions")
 * ```
 */
class Keys internal constructor(private val core: Mindoo) {
    /** Also those that this device does not have. */
    suspend fun all(): List<NamedKey> = core.ask("keys")
    /** Makes a key for these people and the one at this device. The others get it with the next [Tenant.sync] on both sides. */
    suspend fun create(id: String, title: String? = null, comment: String? = null, people: List<String> = listOf()) {
        core.tell("createKey", "id" to id, "title" to title, "comment" to comment, "members" to people)
    }
    /** They can read all that was written with it, also before. */
    suspend fun share(id: String, people: List<String>) {
        core.tell("shareKey", "id" to id, "members" to people)
    }
    /**
     * Their devices delete the key, and the others get a new one: what is written from then on stays closed even to somebody
     * who kept a copy of the old one.
     */
    suspend fun unshare(id: String, people: List<String>) {
        core.tell("unshareKey", "id" to id, "members" to people)
    }
    /** Nobody gets it any more. Whoever has it keeps it, and with it the documents. */
    suspend fun delete(id: String) {
        core.tell("deleteKey", "id" to id)
    }
    /** The key of new documents in a database. Null: everybody in the tenant can read them. */
    suspend fun ofDatabase(database: String): String? = core.ask("databaseKey", "database" to database)
    /**
     * From the next [Tenant.sync] on, all devices create documents in this database with the key, unless they name another
     * one or readers. Those that are there stay as they are. It needs limits, see [Administration.setAccess].
     */
    suspend fun setForDatabase(database: String, id: String?) {
        core.tell("setDatabaseKey", "database" to database, "id" to id)
    }
}
