package de.mindoo.mindoodb

import java.time.Instant
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject
import uniffi.mindoodb_ffi.Mindoo

/** Somebody who was let into the tenant, also after they were removed. */
@Serializable data class Member(
    val name: String,
    /** The person at this device. */
    val isMe: Boolean,
    /** Those that name the person. A group can be in others. */
    val groups: List<String>,
    val devices: List<MemberDevice>,
)
@Serializable data class MemberDevice(
    val id: String,
    val label: String,
    /** It gets nothing any more: an administrator removed it, or the person did. */
    val isRemoved: Boolean,
    /** It shall delete the tenant when it connects next. */
    val shallWipe: Boolean,
    val isThis: Boolean,
    /** The [id] of the device that added it. Null if an administrator let it in. */
    val addedBy: String? = null,
)
@Serializable data class MemberGroup(val name: String, val members: List<String>)
/** What a rule is about. */
@Serializable enum class AccessOperation {
    @SerialName("create") CREATE,
    @SerialName("change") CHANGE,
    @SerialName("delete") DELETE,
    @SerialName("undelete") UNDELETE,
    /** Shortens what has to be read of a long history. */
    @SerialName("snapshot") SNAPSHOT,
    @SerialName("read") READ,
    /** Documents of others, where people otherwise only see their own. */
    @SerialName("readOthers") READ_OTHERS,
    /** Leaving a document for people in a database that one cannot read. */
    @SerialName("deposit") DEPOSIT,
    /** Language models, in apps that have some. */
    @SerialName("useAi") USE_AI,
    @SerialName("useVoice") USE_VOICE,
}
/** What people may do where no rule says otherwise. */
@Serializable data class Access(
    val create: Boolean = true,
    val change: Boolean = true,
    val delete: Boolean = true,
    val undelete: Boolean = true,
    val read: Boolean = true,
    /** False: people only see the documents that they created. */
    val readOthers: Boolean = true,
)
/** Allows or forbids something to some people. Whatever forbids wins. */
@Serializable data class AccessRule(
    val operation: AccessOperation,
    /** `*` for all. To read and to leave documents also the start of a name with a `*`. */
    val database: String,
    val allow: Boolean = true,
    /** Names, or a star, a slash and `Acme` for all of Acme. */
    val people: List<String> = listOf(),
    val groups: List<String> = listOf(),
    val everyone: Boolean = false,
    val admins: Boolean = false,
    /** Whoever created the document. */
    val author: Boolean = false,
    /**
     * Only for documents that meet all of them, `{ "key": "status", "op": "equals", "value": "open" }`. The server cannot
     * read documents, so the devices of the others check it.
     */
    val conditions: List<JsonObject>? = null,
    val description: String? = null,
    /** Only for [AccessOperation.DEPOSIT]: for how many people one document may be. */
    val maxRecipients: Int? = null,
    /** Only for [AccessOperation.DEPOSIT]: how the ids of the documents may start. */
    val idPrefixes: List<String>? = null,
    /** Empty for a new one. */
    val id: String = "",
)

/** What to do, as the core reads it. */
@Serializable internal data class ManageRequest(
    @SerialName("do") val what: String,
    val name: String? = null,
    val device: String? = null,
    val wipe: Boolean? = null,
    val group: String? = null,
    val members: List<String>? = null,
    val database: String? = null,
    val access: Access? = null,
    val rule: AccessRule? = null,
    val operation: AccessOperation? = null,
    val id: String? = null,
    val fields: JsonObject? = null,
    val reason: String? = null,
    val code: String? = null,
    val allow: Boolean? = null,
    val password: String? = null,
    val devices: List<String>? = null,
    val waits: Boolean? = null,
)
private val requests = kotlinx.serialization.json.Json { encodeDefaults = true; explicitNulls = false }
internal suspend inline fun <reified T> Mindoo.ask(request: ManageRequest): T = json.decodeFromString(order(request))
/** For what has no answer. */
internal suspend fun Mindoo.order(request: ManageRequest): String = inBackground { manage(requests.encodeToString(ManageRequest.serializer(), request)) }

/** The same, for what few need. */
internal suspend inline fun <reified T> Mindoo.ask(what: String, vararg more: Pair<String, Any?>): T = json.decodeFromString(tell(what, *more))
internal suspend fun Mindoo.tell(what: String, vararg more: Pair<String, Any?>): String =
    inBackground { manage(fieldsOf("do" to what, *more).toString()) }

/** Somebody whom the founder of the tenant made an administrator, at one device. */
@Serializable data class Admin(
    val id: String,
    val name: String,
    /** What the device is called. */
    val label: String,
    val status: AdminStatus,
    @SerialName("from") private val start: Long,
    @SerialName("until") private val end: Long? = null,
    val isThis: Boolean,
) {
    val from: Instant get() = Instant.ofEpochMilli(start)
    val until: Instant? get() = end?.let(Instant::ofEpochMilli)
}
@Serializable enum class AdminStatus {
    /** The time has not come. */
    @SerialName("scheduled") SCHEDULED,
    @SerialName("active") ACTIVE,
    /** Active, and the end is set. */
    @SerialName("ending") ENDING,
    @SerialName("ended") ENDED,
}
/** Who asks to become an administrator. */
@Serializable data class AdminRequest(
    val name: String,
    /** What the device is called. */
    val label: String,
    /** To compare with the one on their screen. */
    val code: String,
)
/** Documents that all devices and servers erase. */
@Serializable data class Purge(
    val id: String,
    val database: String,
    val documents: List<String>,
    val reason: String? = null,
    @SerialName("date") private val at: Long,
) {
    val date: Instant get() = Instant.ofEpochMilli(at)
}
/** A server that says when it received something. [url] is null if nobody noted it. */
@Serializable data class TrustedServer(val id: String, val url: String? = null)
/** What an administrator signed for a service: in base64, and the public key it belongs to, which the service has to know from before. */
@Serializable data class ServiceSignature(val signature: String, val key: String)
@Serializable data class GroupMail(val group: String, val address: String)
/**
 * Its databases are `tmail_<id>` for mail and `tcal_<id>` for appointments, which only the group can read. Others can put
 * something in.
 */
@Serializable data class TeamMailbox(val group: String, val id: String)

/**
 * Who is in the tenant, in which groups, and what they may do. Members can read all of it, only administrators can
 * change it, and others get it with the next [Tenant.sync] on both sides.
 *
 * ```
 * team.administration.addToGroup("Editors", listOf("Ben Miller/Acme"))
 * team.administration.setAccess(Access(change = false, delete = false))
 * team.administration.setRule(AccessRule(AccessOperation.CHANGE, "notes", groups = listOf("Editors")))
 * team.sync()
 * ```
 */
class Administration internal constructor(private val core: Mindoo) {
    /** Everybody who was let in, also those who were removed. */
    suspend fun members(): List<Member> = core.ask(ManageRequest("members"))
    /**
     * Takes one device away from somebody, or all. It gets nothing any more, and nothing new from it counts. It keeps
     * what it has, unless you [wipe] it: then it deletes the tenant when it connects next. Also for a device that is out
     * already.
     */
    suspend fun removeMember(name: String, device: MemberDevice? = null, wipe: Boolean = false) {
        core.order(ManageRequest("removeMember", name = name, device = device?.id, wipe = wipe))
    }
    /** As long as the device has not connected. It stays removed. */
    suspend fun cancelWipe(name: String, device: MemberDevice? = null) {
        core.order(ManageRequest("cancelWipe", name = name, device = device?.id))
    }

    suspend fun groups(): List<MemberGroup> = core.ask(ManageRequest("groups"))
    /** Makes the group if there is none. Members are people, other groups, or a star, a slash and `Acme` for all of Acme. */
    suspend fun addToGroup(group: String, members: List<String>) {
        core.order(ManageRequest("addToGroup", group = group, members = members))
    }
    suspend fun removeFromGroup(group: String, members: List<String>) {
        core.order(ManageRequest("removeFromGroup", group = group, members = members))
    }
    /** Rules that name it stay. */
    suspend fun deleteGroup(group: String) {
        core.order(ManageRequest("deleteGroup", group = group))
    }

    /**
     * Null: there are no limits, everybody may do everything, and no rule counts. A new tenant begins like that. For a
     * database with what counts for all, where it has nothing of its own.
     */
    suspend fun access(database: String? = null): Access? = core.ask(ManageRequest("access", database = database))
    /**
     * What people may do where no rule says otherwise. Without a database it is for all of them, and switches limits on:
     * only then those of a database and rules count.
     */
    suspend fun setAccess(access: Access, database: String? = null) {
        core.order(ManageRequest("setAccess", database = database, access = access))
    }
    /** Switches all limits off, also rules. With a database: it is like the others again. */
    suspend fun clearAccess(database: String? = null) {
        core.order(ManageRequest("setAccess", database = database))
    }
    suspend fun rules(): List<AccessRule> = core.ask(ManageRequest("rules"))
    /** Adds a rule, or replaces the one with this id. Returns the id. */
    suspend fun setRule(rule: AccessRule): String = core.ask(ManageRequest("setRule", rule = rule))
    suspend fun deleteRule(id: String) {
        core.order(ManageRequest("deleteRule", id = id))
    }

    // ---- further administrators

    /**
     * Makes this device a key of its own to administer the tenant with. Send the answer to whoever founded the tenant, who
     * gives it to [addAdmin]. It counts after a [Tenant.sync] there and then here. Asking again gives the same key.
     * [device] is what people call this device, [password] that of the tenant here.
     */
    suspend fun requestToBeAdmin(device: String, password: String): String =
        core.ask("requestToBeAdmin", "label" to device, "password" to password)
    /** Who asks. Compare the code with the one on their screen before [addAdmin]. */
    suspend fun readAdminRequest(request: String): AdminRequest = core.ask("readAdminRequest", "request" to request)
    /**
     * They may do all that the founder can, but not make others administrators or decide which servers are trusted.
     * [from]: not before that time.
     */
    suspend fun addAdmin(request: String, from: Instant? = null) {
        core.tell("addAdmin", "request" to request, "from" to from?.toEpochMilli())
    }
    /** Those whom the founder added, also after their time is over. */
    suspend fun admins(): List<Admin> = core.ask("admins")
    /** From [date] on, or at once, what they do as administrator does not count any more. What they did stays. */
    suspend fun endAdmin(admin: Admin, date: Instant? = null) {
        core.tell("endAdmin", "id" to admin.id, "at" to date?.toEpochMilli())
    }
    /** Takes the end back, also one that has passed: then they are administrator again from now on. */
    suspend fun resumeAdmin(admin: Admin) {
        core.tell("resumeAdmin", "id" to admin.id)
    }

    // ---- databases and servers

    /**
     * Erases documents with their history and files, here at once, and on servers and all other devices when they sync.
     * Nothing brings them back. Returns the id of the order.
     */
    suspend fun purge(database: String, documents: List<String>, reason: String? = null): String =
        core.ask("purge", "database" to database, "documents" to documents, "reason" to reason)
    /** What administrators had erased, the latest first. */
    suspend fun purges(): List<Purge> = core.ask("purges")
    /**
     * For devices and servers that have not done it yet. What is erased stays erased there, but a device that still has a
     * document brings it back.
     */
    suspend fun cancelPurge(purge: Purge) {
        core.tell("cancelPurge", "id" to purge.id)
    }
    /** Null: everybody in the tenant can start a database. */
    suspend fun allowedDatabases(): List<String>? = core.ask("allowedDatabases")
    /**
     * From now on, everybody, also administrators, can only open and sync these databases. What is there already in others
     * stays where it is. Null: all.
     */
    suspend fun setAllowedDatabases(databases: List<String>?) {
        core.tell("setAllowedDatabases", "databases" to databases)
    }
    /**
     * Those whose word counts for when something was written, see [Database.asOf] with `confirmed`. [Tenant.publish] adds
     * the server of the tenant.
     */
    suspend fun trustedServers(): List<TrustedServer> = core.ask("trustedServers")
    /** Asks the server at this address for its key. Only for whoever founded the tenant. */
    suspend fun trustServer(url: String) {
        core.tell("trustServer", "url" to url)
    }
    /** Its word does not count any more for what comes from now on. */
    suspend fun distrustServer(server: TrustedServer) {
        core.tell("distrustServer", "id" to server.id)
    }

    // ---- a service of the operator

    /**
     * For a service that the operator runs beside the server and that knows the key of the administrator, such as one for
     * storage or billing. The signature is over `mindoodb-service/v1`, a zero byte and the text, so it is good for nothing
     * else in MindooDB. The text has to say for which service it is, what it asks for and when: whoever gets it could send it
     * somewhere else, or again.
     */
    suspend fun signForService(text: String): ServiceSignature = core.ask("signForService", "text" to text)

    // ---- mail of groups

    /** Where mail for all members of a group goes. */
    suspend fun groupMails(): List<GroupMail> = core.ask("groupMails")
    /** Null takes the address away. */
    suspend fun setGroupMail(group: String, address: String?) {
        core.tell("setGroupMail", "group" to group, "address" to address)
    }
    suspend fun teamMailboxes(): List<TeamMailbox> = core.ask("teamMailboxes")
    /** Gives a group the databases of a [TeamMailbox]. Returns the id. One that is there stays. */
    suspend fun createTeamMailbox(group: String): String = core.ask("createTeamMailbox", "group" to group)
    /** Nobody can read its databases any more. */
    suspend fun removeTeamMailbox(group: String) {
        core.tell("removeTeamMailbox", "group" to group)
    }
}
