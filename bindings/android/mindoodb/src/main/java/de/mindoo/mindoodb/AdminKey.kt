package de.mindoo.mindoodb

import java.time.Instant
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import uniffi.mindoodb_ffi.Mindoo

/** What a device can do as administrator. */
@Serializable enum class AdminAccess {
    /** The person is no administrator. */
    @SerialName("none") NONE,
    /** Everything: only this device has the key. */
    @SerialName("whole") WHOLE,
    /** Another device of the person, or the sheet, has to open the key. */
    @SerialName("locked") LOCKED,
    /** Another device was asked and has not answered yet. */
    @SerialName("asked") ASKED,
    /** The person said no there. */
    @SerialName("refused") REFUSED,
    /** Everything, for a few minutes. */
    @SerialName("open") OPEN,
}
@Serializable data class AdminKeyState(
    val access: AdminAccess,
    /** The labels of the devices with a part. */
    val devices: List<String>,
    /** It is the key of whoever founded the tenant, which can make others administrators, and not one of this device alone. */
    val isFounder: Boolean,
    private val until: Long? = null,
) {
    /** If it is open. */
    val openUntil: Instant? get() = until?.let(Instant::ofEpochMilli)
}
@Serializable data class AdminKeySheet(
    /** To print, best as a QR code: nobody can show it again. */
    val code: String,
    /** The labels of the devices with a part. */
    val devices: List<String>,
)
/** Another device of the person wants to act as administrator. */
@Serializable data class AdminKeyRequest(
    val id: String,
    /** The label of that device. */
    val device: String,
    /** What for, as that device says. */
    val reason: String,
)

/**
 * The key that makes a person administrator. At first it is whole on the device that founded the tenant, and is lost
 * with it. Once it is shared, each device of the person has a part, and any two open it together, or one with the sheet.
 *
 * ```
 * val sheet = phone.adminKey.share()                    // after a second device was added: print sheet.code
 *
 * tablet.adminKey.ask("Let Ben in")                     // later, to be administrator for five minutes
 * phone.sync()
 * for (request in phone.adminKey.requests()) {          // show it, and only if the person agrees:
 *     phone.adminKey.answer(request, allow = true)
 * }
 * tablet.sync()                                         // now adminKey.state() is OPEN there
 * ```
 */
class AdminKey internal constructor(private val core: Mindoo) {
    suspend fun state(): AdminKeyState = core.ask(ManageRequest("adminKey"))
    /**
     * Gives each device of the person a part, and returns a sheet to print: with it, one device alone can open the key,
     * also a new one after all others were lost. Nobody can show it again. It needs the server, a second device, and the
     * whole or an open key. Do it again after a device was lost, once that one is removed, and destroy the earlier sheet:
     * the key stays the same, so a lost device and that sheet still open it. A device that is added while the key is open gets a part too.
     *
     * Without `devices`, all of the person's devices get a part. That fails if a device that has been removed had added some
     * of them, since a thief may have done it: look at `addedBy` of your own `devices` in `members`, remove those you do not
     * know, and pass the others.
     */
    suspend fun share(devices: List<MemberDevice>? = null): AdminKeySheet =
        core.ask(ManageRequest("shareAdminKey", devices = devices?.map { it.id }))
    /**
     * Asks the other devices of the person to open the key here. They show the [reason]. After a [Tenant.sync] there and
     * one here, [state] has the answer. Nobody answers after ten minutes.
     */
    suspend fun ask(reason: String) {
        core.order(ManageRequest("askForAdminKey", reason = reason))
    }
    /**
     * The same, and waits for the answer, for at most [timeout]: after ten minutes nobody can answer any more. No [Tenant.sync]
     * is needed here. `access` is `OPEN` if the person agreed, `REFUSED` if not, and `ASKED` if nobody has answered. The other
     * device has to learn of it, see [requests].
     */
    suspend fun askAndWait(reason: String, timeout: Duration = 10.minutes): AdminKeyState {
        core.order(ManageRequest("askForAdminKey", reason = reason, waits = true))
        // Without a server the answer comes directly from the other device.
        val news = changes { core.followServer(it) }.catch { }
        val clock = flow { while (true) { emit(Unit); delay(10.seconds) } }
        return withTimeoutOrNull(timeout) {
            merge(news, clock).conflate().map { core.ask<AdminKeyState>(ManageRequest("adminAnswer")) }.first { it.access != AdminAccess.ASKED }
        } ?: state()
    }
    /** Opens the key with the code of the sheet. */
    suspend fun open(code: String) {
        core.order(ManageRequest("openAdminKey", code = code))
    }
    /** Before the five minutes are over. */
    suspend fun lock() {
        core.order(ManageRequest("lockAdminKey"))
    }
    /** What the other devices of the person ask this one, after a [Tenant.sync]. */
    suspend fun requests(): List<AdminKeyRequest> = core.ask(ManageRequest("adminKeyRequests"))
    /** Let the person decide: whoever has the other device in hand is administrator then. */
    suspend fun answer(request: AdminKeyRequest, allow: Boolean) {
        core.order(ManageRequest("answerAdminKey", id = request.id, allow = allow))
    }
}
