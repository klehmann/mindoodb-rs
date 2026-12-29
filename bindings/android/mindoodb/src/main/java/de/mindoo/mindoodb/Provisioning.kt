package de.mindoo.mindoodb

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.encodeToJsonElement
import uniffi.mindoodb_ffi.Mindoo

/** Who something is for. A star, a slash and `Acme` is no person here: use a group. */
@Serializable data class Audience(
    val people: List<String> = listOf(),
    val groups: List<String> = listOf(),
    val exceptPeople: List<String> = listOf(),
    val exceptGroups: List<String> = listOf(),
)
/** An app that people get. */
@Serializable data class PublishedApp(
    val id: String,
    val version: String = "",
    val title: String = "",
    val comment: String? = null,
    /** How the program registers it. In MindooDB Haven, what it exports for an app. */
    val data: JsonElement = JsonNull,
    val audience: Audience,
)
/** Databases that people have on their devices. */
@Serializable data class SyncSetup(
    val id: String,
    val title: String = "",
    val comment: String? = null,
    val databases: List<String>,
    /** People cannot change it. Otherwise it is what they start with. */
    val isRequired: Boolean = false,
    val audience: Audience,
)
@Serializable data class SyncedDatabase(val database: String, val isRequired: Boolean)
/** What programs work with outside of the tenant. */
enum class Service {
    /** Language models: `allowedEndpoints`, `defaultEndpoint`, `denyUse`, `voice`. */
    LLM,
    /** Calls: `gatewayUrl`, `mediaUrls`. */
    MEDIA,
    /** Websites for events and bookings: `gatewayUrl`, `eventsUrl`, `bookingUrl`. */
    EVENTS,
}

/**
 * What administrators decide for the programs of the people: which apps they get, which databases they have on their devices,
 * and which services programs may use. MindooDB Haven follows it, and so can yours. No server enforces it.
 *
 * ```
 * val sales = Audience(groups = listOf("Sales"))
 * team.provisioning.publishSyncSetup(SyncSetup("sales", databases = listOf("customers"), audience = sales))
 *
 * // On the devices of the others.
 * team.sync(*team.provisioning.myDatabases().map { it.database }.toTypedArray())
 * ```
 */
class Provisioning internal constructor(private val core: Mindoo) {
    /** All that administrators hand out. */
    suspend fun apps(): List<PublishedApp> = core.ask("apps")
    /** Those for the person at this device. */
    suspend fun myApps(): List<PublishedApp> = core.ask("myApps")
    /** Takes the place of one with this id. */
    suspend fun publishApp(app: PublishedApp) {
        core.tell("publishApp", "app" to json.encodeToJsonElement(app))
    }
    suspend fun withdrawApp(id: String) {
        core.tell("withdrawApp", "id" to id)
    }
    suspend fun syncSetups(): List<SyncSetup> = core.ask("syncSetups")
    /** What the person at this device shall have, for [Tenant.sync]. */
    suspend fun myDatabases(): List<SyncedDatabase> = core.ask("myDatabases")
    /** Takes the place of one with this id. */
    suspend fun publishSyncSetup(setup: SyncSetup) {
        core.tell("publishSyncSetup", "setup" to json.encodeToJsonElement(setup))
    }
    suspend fun withdrawSyncSetup(id: String) {
        core.tell("withdrawSyncSetup", "id" to id)
    }
    /** The settings of a service, see [Service]. Null if administrators have not set any. */
    suspend fun service(service: Service): JsonObject? = core.ask("service", "service" to service.name.lowercase())
    /** Null takes them away. */
    suspend fun setService(service: Service, settings: JsonObject?) {
        core.tell("setService", "service" to service.name.lowercase(), "settings" to settings)
    }
}
