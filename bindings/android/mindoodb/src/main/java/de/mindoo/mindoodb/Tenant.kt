package de.mindoo.mindoodb

import java.io.File
import kotlin.time.Duration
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
import uniffi.mindoodb_ffi.cancelFetching
import uniffi.mindoodb_ffi.deleteAt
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
         * Deletes a tenant from this device without its password, such as when nobody knows it any more. What was not
         * synced is lost. No object of it may be in use.
         */
        suspend fun delete(directory: File) = inBackground { deleteAt(directory.path) }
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
        /**
         * Asks to be let into a tenant without a link. Returns a text without secrets for a device that can let this
         * one in, to show as QR code or to send: one of the same person (`addOwnDevice` there), or an administrator's
         * (`readRequest` there). Then `enter` with the address of the server.
         */
        suspend fun requestToJoin(
            directory: File, name: String, password: String, device: String, storage: Storage = Storage.ENCRYPTED,
        ): String = inBackground {
            setStorage(directory.path, storage)
            uniffi.mindoodb_ffi.requestToJoin(directory.path, name, password, device)
        }
        /** What [requestToJoin] returned, as long as it is waiting. */
        suspend fun waitingRequest(directory: File): String? = inBackground { uniffi.mindoodb_ffi.waitingRequest(directory.path) }
        /** The code of a request that is still waiting. */
        suspend fun waitingCode(directory: File): String? = inBackground { uniffi.mindoodb_ffi.waitingCode(directory.path) }

        /**
         * So many seconds the server wants to be left alone, if this device, or others with the same address on the
         * internet, asked it too often. Until then [enter] returns null whether somebody let it in or not.
         */
        fun secondsToWait(directory: File): Int? = uniffi.mindoodb_ffi.secondsToWait(directory.path)?.toInt()
        /**
         * Gets what is new on the server for the tenant in this directory, with a [fetchKey] and without a password, such as
         * in a worker of Android. It stays encrypted, and is there after the next [open], also without a network, or [sync].
         * Nothing is sent. Without [files] the next [sync] brings their contents. It ends after [atMost], or soon after
         * the coroutine is cancelled, and the next one goes on from there. Fails with the kind `NOT_MEMBER` if the key is
         * too old or the device was removed: then somebody has to open the app.
         */
        suspend fun fetchInBackground(directory: File, key: String, files: Boolean = true, atMost: Duration? = null): FetchResult = coroutineScope {
            var isDone = false
            val stopper = launch(start = CoroutineStart.UNDISPATCHED) {
                try { awaitCancellation() } finally { if (!isDone) cancelFetching(directory.path) }
            }
            val seconds = atMost?.inWholeSeconds?.coerceIn(1, Int.MAX_VALUE.toLong())?.toUInt()
            val result = inBackground { uniffi.mindoodb_ffi.fetchInBackground(directory.path, key, files, seconds) }
            isDone = true
            stopper.cancelAndJoin()
            result
        }
        /**
         * Null as long as nobody let this device in. Asking every 15 seconds is enough, servers limit it. After
         * `requestToJoin` it needs the address of the `server` once, or what an administrator with another program
         * answered, `mdb://join-response/…`.
         */
        suspend fun enter(directory: File, password: String, server: String? = null): Tenant? =
            inBackground { uniffi.mindoodb_ffi.enter(directory.path, password, server)?.let(::Tenant) }
        /**
         * Makes this device one of somebody who has lost all of theirs, with the [help] of two contacts, see
         * [Recovery.help], or with one sheet and its password. [password] is a new one for this device. Null if the server
         * wants to be left alone: then call this again later. Contacts are renewed: what the two gave is worthless afterwards.
         */
        suspend fun recover(
            directory: File, password: String, device: String, help: List<Help>, server: String? = null,
            storage: Storage = Storage.ENCRYPTED,
        ): Tenant? = inBackground {
            setStorage(directory.path, storage)
            uniffi.mindoodb_ffi.recover(directory.path, password, device, json.encodeToString(help), server)?.let(::Tenant)
        }
    }

    val id: String get() = core.tenantId()
    /** What people call the tenant. Only members can read it. */
    suspend fun label(): String = inBackground { core.label() }
    fun database(name: String) = Database(core, name)
    /** `team["notes"]` is short for `team.database("notes")`. */
    operator fun get(name: String) = database(name)
    /** When the app goes to the background: the next start is quicker. */
    suspend fun pause() = inBackground { core.pause() }
    override fun close() = core.close()

    // ---- the server

    val server: String? get() = core.server()
    /** Also while the key is locked, see [adminKey]. */
    val isAdmin: Boolean get() = core.isAdmin()
    /**
     * Only on this device, and nobody else learns of it. The data stays as it is: the password protects the keys to it.
     * If the app is ended meanwhile, either the old or the new one is right.
     */
    suspend fun changePassword(from: String, to: String) = inBackground { core.changePassword(from, to) }
    /** Puts the tenant on a server. [user] is the identity file of somebody who may create tenants there. */
    suspend fun publish(url: String, user: String? = null, password: String? = null) = inBackground { core.publish(url, user, password) }
    /**
     * With the server: the databases that are here, and these. [onProgress] is told how far it is, in the context of the
     * caller. Cancelling the coroutine ends it soon; the next one goes on from there.
     */
    suspend fun sync(vararg databases: String, onProgress: suspend (SyncProgress) -> Unit = {}): SyncResult = run(null, databases, onProgress)
    private suspend fun run(device: Device?, databases: Array<out String>, onProgress: suspend (SyncProgress) -> Unit): SyncResult = coroutineScope {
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

    // ---- in the background

    /**
     * A key with which the app gets what is new while nobody has entered the password. Encrypt it with a key of the Android
     * keystore. Whoever has it sees which documents there are and when they change, but can neither read nor change them:
     * the password is still needed for that. It is good for 30 days. So do this after each [open], with the [old] one:
     * the new one lasts longer. Without an old one it may take some seconds.
     */
    suspend fun fetchKey(old: String? = null): String = inBackground { core.fetchKey(old) }
    /** What is fetched is not kept any more. Delete the key, too. */
    suspend fun stopFetching() = inBackground { core.stopFetching() }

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
    /** As [sync], with one of these devices. */
    suspend fun syncWith(device: Device, vararg databases: String, onProgress: suspend (SyncProgress) -> Unit = {}): SyncResult =
        run(device, databases, onProgress)

    // ---- people and devices

    /**
     * A link with which people can ask to join. `label` is a note for administrators. With a `person`, such as `Ben
     * Miller/Acme`, it is only for them and needs no code: whoever has the link is taken for them.
     */
    suspend fun invite(label: String? = null, days: Int = 7, person: String? = null): String =
        inBackground { core.invite(label, days.coerceAtLeast(1).toUInt(), person) }
    /**
     * What `requestToJoin` returned on another device. Compare the `code`, then decide.
     */
    suspend fun readRequest(text: String): JoinRequest = inBackground { core.readRequest(text) }
    suspend fun joinRequests(): List<JoinRequest> = inBackground { core.joinRequests() }
    suspend fun decideRequest(request: JoinRequest, accept: Boolean) = inBackground { core.decideJoinRequest(request.id, accept) }
    /**
     * The databases of the tenant that this device has something of, each with how many changes are not on the server yet.
     * There may be more on the server.
     */
    suspend fun databases(): List<LocalDatabase> = inBackground { core.databases() }
    /**
     * Deletes a database from this device, with its files and what drafts changed in it. It stays on the server and with
     * others, and comes back when `sync` gets its name. Fails if there are changes that are not on the server, unless
     * `unsentToo`: they are lost then.
     */
    suspend fun deleteDatabase(name: String, unsentToo: Boolean = false) = inBackground { core.deleteDatabase(name, unsentToo) }
    /**
     * Deletes all of the tenant from this device, also the keys. The server and others keep what they have, but this
     * device has to join again. Fails if there are changes that are not on the server, or if this device founded the
     * tenant and so has the only keys of its administrator, unless `anyway`. Then nothing can be done with this object.
     */
    suspend fun deleteFromDevice(anyway: Boolean = false) = inBackground { core.deleteTenant(anyway) }
    /**
     * Whether this device may add others of the same person. Administrators can take that right.
     */
    suspend fun canAddDevices(): Boolean = inBackground { core.canAddDevices() }
    /**
     * Lets another device of the same person in, without an administrator, and gives it the keys. `request` is what
     * `requestToJoin` returned there. Whoever has that device can read all that this person can, so take the request
     * from its screen, or compare the code of `readRequest` first.
     */
    suspend fun addOwnDevice(request: String) = inBackground { core.addOwnDevice(request) }
    /**
     * Those that were added with `addOwnDevice`.
     */
    suspend fun ownDevices(): List<OwnDevice> = inBackground { core.ownDevices() }
    /**
     * From the next `sync` on it gets nothing any more. If it was stolen, an administrator has to remove it: it can
     * add devices itself.
     */
    suspend fun removeOwnDevice(device: OwnDevice) = inBackground { core.removeOwnDevice(device.id) }
    /** Whether this device has the keys of its person. If an administrator let it in, another one has to approve it. */
    suspend fun isApproved(): Boolean = inBackground { core.isApproved() }
    /** Members, groups and rights. */
    val administration = Administration(core)
    val adminKey = AdminKey(core)
    val recovery = Recovery(core)
    /** Keys for some people of the tenant. */
    val keys = Keys(core)
    /** Links for people who are not in the tenant. */
    val guests = Guests(core)
    /** Apps, databases and services that administrators set up for others. */
    val provisioning = Provisioning(core)
    /** For comparing before another device approves this one. */
    val deviceCode: String get() = core.deviceCode()
    suspend fun waitingDevices(): List<OwnDevice> = inBackground { core.waitingDevices() }
    suspend fun decideDevice(device: OwnDevice, approve: Boolean) = inBackground { core.decideDevice(device.id, approve) }
}
