package de.mindoo.mindoodb

import java.time.Instant
import kotlinx.serialization.Serializable
import uniffi.mindoodb_ffi.Mindoo

@Serializable data class RecoveryContacts(
    val names: List<String>,
    /** False if an administrator has withdrawn it: then name them again. */
    val isActive: Boolean,
    private val since: Long,
) {
    /** When they were named. */
    val date: Instant get() = Instant.ofEpochMilli(since)
}
/** What somebody hands to a person who has lost their devices, or a sheet with its password. */
@Serializable data class Help(
    /** To send or to show as a QR code. */
    val text: String,
    /** To say in another way, such as on the phone. */
    val password: String,
)
/** What would be left after this device was lost. */
@Serializable data class RecoveryProtection(
    /** Of the person, with this one. */
    val devices: Int,
    /** Two of them can still help. */
    val hasContacts: Boolean,
    val hasSheet: Boolean,
    /** By any of them. Otherwise nobody can bring the person back. */
    val isProtected: Boolean,
)

/**
 * Ways back for a person who has lost all devices. Without one, nobody can bring them back, not even an administrator:
 * what they had is encrypted with keys that only their devices have. See [Tenant.recover].
 *
 * ```
 * anna.recovery.setContacts(listOf("Ben Miller/Acme", "Cleo Jones/Acme", "Dora Lee/Acme"))
 *
 * // Anna has lost her phone and calls two of them.
 * val help = listOf(ben, cleo).map { it.recovery.help("Anna Smith/Acme") }
 * val back = Tenant.recover(directory, newPassword, "New phone", help)
 * ```
 */
class Recovery internal constructor(private val core: Mindoo) {
    /**
     * Any two of these people can bring the person back from now on, and could also act as them if they agreed to.
     * Replaces an earlier choice. It needs the server.
     */
    suspend fun setContacts(names: List<String>) {
        core.order(ManageRequest("setRecoveryContacts", members = names))
    }
    suspend fun contacts(): RecoveryContacts? = core.ask(ManageRequest("recoveryContacts"))
    suspend fun removeContacts() {
        core.order(ManageRequest("removeRecoveryContacts"))
    }
    /** Who has named the person at this device. */
    suspend fun peopleToHelp(): List<String> = core.ask(ManageRequest("peopleToHelp"))
    /**
     * For somebody who has lost their devices: a text to send and a password to say in another way. Only after talking to
     * them, since others may pretend to have lost a device.
     */
    suspend fun help(name: String): Help = core.ask(ManageRequest("helpToRecover", name = name))
    /**
     * A text to print, best as a QR code, that brings the person back together with this password of at least 8
     * characters. It can be used more than once. Earlier ones are worthless then. It needs the server.
     */
    suspend fun createSheet(password: String): String = core.ask(ManageRequest("createRecoverySheet", password = password))
    /** No sheet works any more. */
    suspend fun removeSheets() {
        core.order(ManageRequest("removeRecoverySheets"))
    }
    /** Whether the person could come back after losing this device. */
    suspend fun protection(): RecoveryProtection = core.ask(ManageRequest("recoveryProtection"))
}
