package de.mindoo.mindoodb

import java.io.File
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mindoodb_ffi.ChangeListener
import uniffi.mindoodb_ffi.Mindoo
import uniffi.mindoodb_ffi.SyncListener
import uniffi.mindoodb_ffi.hasTenant
import uniffi.mindoodb_ffi.setStorage

/** The library waits for the disk and the network, so its calls run on [Dispatchers.IO]. */
@PublishedApi internal suspend fun <T> inBackground(work: () -> T): T = withContext(Dispatchers.IO) { work() }

/**
 * Changes that come faster than they are looked at count as one. With [andNow] there is also one at
 * the beginning, after which none is missed.
 */
internal fun changes(andNow: Boolean = false, start: (ChangeListener) -> AutoCloseable): Flow<Unit> = callbackFlow {
    val subscription = start(object : ChangeListener {
        override fun changed() { trySend(Unit) }
    })
    if (andNow) trySend(Unit)
    awaitClose { subscription.close() }
}.conflate().flowOn(Dispatchers.IO)

/**
 * A tenant on this device: the databases that some people share, with the keys of one of them.
 * Everything is in one directory.
 *
 * ```
 * val team = Tenant.create(File(filesDir, "team"), "Our team", "Anna Smith/Acme", password)
 * val notes = team["notes"]
 * val id = notes.create(buildJsonObject { put("title", "Milk") })
 * ```
 */
class Tenant internal constructor(
    /** The generated interface, whose calls wait. */
    val core: Mindoo,
) : AutoCloseable {
    companion object {
        fun exists(directory: File) = hasTenant(directory.path)
        /**
         * Founds a tenant, of which this device is the administrator. People read its [label]; its [id]
         * is made here and is unique. [name] is the person with their organization, `Anna Smith/Acme` or
         * `cn=Anna Smith/o=Acme`: rules can then apply to all of Acme. [storage] cannot be changed later.
         */
        suspend fun create(directory: File, label: String, name: String, password: String, storage: Storage = Storage.ENCRYPTED) = inBackground {
            setStorage(directory.path, storage)
            Tenant(Mindoo.create(directory.path, label, name, password))
        }
        suspend fun open(directory: File, password: String) = inBackground { Tenant(Mindoo.open(directory.path, password)) }
        /**
         * Asks to be let into a tenant. Returns a code to compare with the administrator. Then
         * [enter] until it returns something. [name] as in [create].
         */
        suspend fun askToJoin(
            directory: File, link: String, name: String, password: String, device: String, storage: Storage = Storage.ENCRYPTED,
        ): String = inBackground {
            setStorage(directory.path, storage)
            uniffi.mindoodb_ffi.askToJoin(directory.path, link, name, password, device)
        }
        /** The code of a request that is still waiting. */
        suspend fun waitingCode(directory: File): String? = inBackground { uniffi.mindoodb_ffi.waitingCode(directory.path) }
        /** Null as long as nobody let this device in. */
        suspend fun enter(directory: File, password: String): Tenant? =
            inBackground { uniffi.mindoodb_ffi.enter(directory.path, password)?.let(::Tenant) }
    }

    val id: String get() = core.tenantId()
    /** What people call the tenant. Only members can read it. */
    suspend fun label(): String = inBackground { core.label() }
    operator fun get(database: String) = Database(core, database)
    /** When the app goes to the background: the next start is quicker. */
    suspend fun pause() = inBackground { core.pause() }
    override fun close() = core.close()

    // ---- the server

    val server: String? get() = core.server()
    val isAdmin: Boolean get() = core.isAdmin()
    /**
     * Only on this device, and nobody else learns of it. The data stays as it is: the password protects the keys to it.
     * If the app is ended meanwhile, either the old or the new one is right.
     */
    suspend fun changePassword(old: String, new: String) = inBackground { core.changePassword(old, new) }
    /** Puts the tenant on a server. [user] is the identity file of somebody who may create tenants there. */
    suspend fun publish(url: String, user: String? = null, password: String? = null) = inBackground { core.publish(url, user, password) }
    /**
     * With the server, or with a [device]: the databases that are here, and these. [onProgress] is told how far it is, in
     * the context of the caller. Cancelling the coroutine ends it soon; the next one goes on from there.
     */
    suspend fun sync(vararg databases: String, device: Device? = null, onProgress: suspend (SyncProgress) -> Unit = {}): SyncResult = coroutineScope {
        val steps = Channel<SyncProgress>(Channel.CONFLATED)
        val listener = object : SyncListener {
            override fun progressed(progress: SyncProgress) { steps.trySend(progress) }
        }
        val teller = launch { for (step in steps) onProgress(step) }
        val stopper = launch(start = CoroutineStart.UNDISPATCHED) { try { awaitCancellation() } finally { if (!teller.isCompleted) core.cancelSync() } }
        val result = inBackground { try { core.sync(device?.id, databases.toList(), listener) } finally { steps.close() } }
        teller.join()
        stopper.cancelAndJoin()
        result
    }
    /** Something is new on the server, or the connection is back: time for [sync]. */
    val serverChanges: Flow<Unit> get() = changes { core.followServer(it) }

    // ---- drafts

    /** See [Draft]. */
    suspend fun createDraft(label: String? = null): Draft = inBackground { core.createDraft(label) }.let { id -> drafts().first { it.id == id } }
    /** The oldest first. They are still there after the app was closed. */
    suspend fun drafts(): List<Draft> = inBackground { json.decodeFromString<List<DraftInfo>>(core.drafts()).map { Draft(core, it) } }

    // ---- directly between devices

    /**
     * From now on other devices of the tenant can sync with this one, without the server. They learn
     * about it by the next [sync]. [label] is what people call this device.
     */
    suspend fun startDirect(label: String, reach: Reach = Reach.EVERYWHERE) = inBackground { core.startDirect(reach, label) }
    suspend fun stopDirect() = inBackground { core.stopDirect() }
    val isDirect: Boolean get() = core.isDirect()
    /** The others that can be reached, as far as this device knows by its last sync. */
    suspend fun devices(): List<Device> = inBackground { core.devices() }

    // ---- people and devices

    /** A link with which people can ask to join. [label] is a note for administrators. */
    suspend fun invite(label: String? = null, days: Int = 7): String = inBackground { core.invite(label, days.coerceAtLeast(1).toUInt()) }
    suspend fun joinRequests(): List<JoinRequest> = inBackground { core.joinRequests() }
    suspend fun decide(request: JoinRequest, accept: Boolean) = inBackground { core.decideJoinRequest(request.id, accept) }
    /** Whether this device has the keys of its person. A second device gets them from the first. */
    suspend fun isApproved(): Boolean = inBackground { core.isApproved() }
    /** For comparing before another device approves this one. */
    val deviceCode: String get() = core.deviceCode()
    suspend fun waitingDevices(): List<OwnDevice> = inBackground { core.waitingDevices() }
    suspend fun decide(device: OwnDevice, approve: Boolean) = inBackground { core.decideDevice(device.id, approve) }
}
