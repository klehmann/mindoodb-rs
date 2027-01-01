package de.mindoo.mindoodb

import java.time.Instant
import kotlinx.serialization.SerialName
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
    /** Whether administrators give it to people. Otherwise it was made or imported on this device, and [people] is empty. */
    val isShared: Boolean,
    /**
     * Those on this device, newest first. New documents are written with the first one, and each opens what was written
     * with it.
     */
    val versions: List<KeyVersion>,
)

/**
 * A key can have several versions under its name: from [Keys.renew], or because somebody else's with the same name was
 * imported.
 */
@Serializable data class KeyVersion(
    /** The same on all devices. It says nothing about the key itself. */
    val id: String,
    @SerialName("created") private val made: Long? = null,
    @SerialName("added") private val came: Long? = null,
) {
    /** When it was made. Null if nobody noted it. */
    val created: Instant? get() = made?.let(Instant::ofEpochMilli)
    /** When it came to this device. */
    val added: Instant? get() = came?.let(Instant::ofEpochMilli)
}

/**
 * Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a whole
 * database, or for single documents. Administrators give them to people; [createLocal] and a file need none.
 *
 * ```
 * team.keys.create("board", "The board", people = listOf("Ben Miller/Acme"))
 * team["decisions"].create(fieldsOf("title" to "New office"), key = "board")
 * team.sync("decisions")
 * ```
 */
class Keys internal constructor(private val core: Mindoo) {
    /** Also those that this device does not have, and those that only this device knows of. */
    suspend fun all(): List<NamedKey> = core.ask("keys")
    /** Makes a key for these people and the one at this device. The others get it with the next [Tenant.sync] on both sides. */
    suspend fun create(id: String, title: String? = null, comment: String? = null, people: List<String> = listOf()) {
        core.tell("createKey", "id" to id, "title" to title, "comment" to comment, "members" to people)
    }
    /**
     * Makes a key that only this device has. Nobody has to be an administrator for it. Others get it in a file of
     * `exportKeys`, or with `share` from an administrator who has it.
     */
    suspend fun createLocal(id: String) { core.tell("createLocalKey", "id" to id) }
    /**
     * What is written from now on has a new key, and the old one still opens what is there. If administrators give the
     * key to people, only administrators can do it, and the people get it with the next `sync`. Otherwise they need a
     * new file of `exportKeys`.
     */
    suspend fun renew(id: String) { core.tell("renewKey", "id" to id) }
    /**
     * Takes a key from this device that no administrator gives to people. Here, what was written with it can only be
     * read again after `importKeys`, and if nobody else has the key and there is no file, by nobody ever.
     */
    suspend fun removeLocal(id: String) { core.tell("removeLocalKey", "id" to id) }
    /**
     * The text of a file with these keys in all versions, encrypted with a password: for `importKeys` on another
     * device, for a backup, and for Haven. Whoever has the file and the password can read what was written with the keys.
     */
    suspend fun exportKeys(ids: List<String>, password: String): String = core.ask("exportKeys", "ids" to ids, "password" to password)
    /**
     * Takes a single one of [NamedKey.versions] from this device, as [removeLocal] does with all. Not one that
     * administrators give to people.
     */
    suspend fun removeVersion(id: String, version: String) { core.tell("removeKeyVersion", "id" to id, "version" to version) }
    /** The text of a file with a single one of [NamedKey.versions], otherwise like [exportKeys]. */
    suspend fun exportVersion(id: String, version: String, password: String): String =
        core.ask("exportKeyVersion", "id" to id, "version" to version, "password" to password)
    /**
     * Takes over the keys from a file of `exportKeys` or of Haven and returns their ids. Keys that are here already
     * stay, so an app can bring its keys along and do this at every start. All or none: a wrong password changes
     * nothing.
     */
    suspend fun importKeys(file: String, password: String): List<String> = core.ask("importKeys", "file" to file, "password" to password)
    /**
     * They can read all that was written with it, also before. Also for a key that was made or imported on this device.
     */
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
    /** Administrators do not give it to anybody any more. Whoever has it keeps it, and with it the documents. */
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
