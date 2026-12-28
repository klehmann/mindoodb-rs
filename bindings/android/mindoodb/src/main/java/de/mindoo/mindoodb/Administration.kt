package de.mindoo.mindoodb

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
)
private val requests = kotlinx.serialization.json.Json { encodeDefaults = true; explicitNulls = false }
internal suspend inline fun <reified T> Mindoo.ask(request: ManageRequest): T = json.decodeFromString(order(request))
/** For what has no answer. */
internal suspend fun Mindoo.order(request: ManageRequest): String = inBackground { manage(requests.encodeToString(ManageRequest.serializer(), request)) }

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
}
