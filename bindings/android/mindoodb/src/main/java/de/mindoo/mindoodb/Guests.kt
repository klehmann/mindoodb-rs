package de.mindoo.mindoodb

import java.time.Instant
import java.util.Base64
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import uniffi.mindoodb_ffi.Mindoo
import uniffi.mindoodb_ffi.guest

/** What links for guests may do at most. [maxBytes]: of all files and documents of one link. */
@Serializable data class GuestAccess(val maxDays: Int = 90, val maxBytes: Long = 25L * 1024 * 1024)
@Serializable data class CreatedGuestLink(
    val id: String,
    /** Put it after the `#` of the address of a page of yours, which never gets to a server. Nobody can show it again. */
    val link: String,
)
/** A link that this person made. */
@Serializable data class GuestLink(
    val id: String,
    val name: String,
    val isUpload: Boolean,
    /** Where the copy is, or where documents get to: their ids start with `memo_t` and the id of the link. */
    val database: String,
    @SerialName("until") private val end: Long,
    val isRevoked: Boolean,
) {
    val until: Instant get() = Instant.ofEpochMilli(end)
}
/** What the server knows about a link. */
@Serializable data class GuestLinkUsage(
    /** How often a guest came in. */
    val signIns: Long,
    /** What was handed in. */
    val documents: Long,
    val bytes: Long,
    /** After too many wrong PINs, until there is a new one. */
    val isLocked: Boolean,
)
/** What a link says before the PIN. */
@Serializable data class GuestLinkInfo(val name: String, val isUpload: Boolean, val server: String)
@Serializable class GuestFile(
    val fileName: String,
    val mimeType: String = "application/octet-stream",
    @Serializable(Base64Bytes::class) val data: ByteArray,
)
private object Base64Bytes : KSerializer<ByteArray> {
    override val descriptor = PrimitiveSerialDescriptor("de.mindoo.mindoodb.Base64Bytes", PrimitiveKind.STRING)
    override fun serialize(encoder: Encoder, value: ByteArray) = encoder.encodeString(Base64.getEncoder().encodeToString(value))
    override fun deserialize(decoder: Decoder): ByteArray = Base64.getDecoder().decode(decoder.decodeString())
}
@Serializable class GuestContent(val fields: JsonObject, val files: List<GuestFile>)
/** The PIN was wrong, or the link does not work any more. */
class GuestRefused(message: String, val isLocked: Boolean, val attemptsLeft: Int?) : Exception(message) {
    val kind: ErrorKind get() = ErrorKind.LinkRefused
}
@Serializable private class Refusal(val message: String, val isLocked: Boolean, val attemptsLeft: Int? = null)

/**
 * Links for people who are not in the tenant: to read one document, or to hand some in. Everything stays encrypted on the
 * server, for the key is in the link.
 *
 * ```
 * team.guests.setAccess(GuestAccess())                  // once, by an administrator
 * val link = team.guests.createReadLink("reports", id, name = "Anna Smith", pin = "4711", days = 14, limit = 5).link
 *
 * // The guest, who needs no tenant.
 * val content = Guests.open(link, "4711")
 * ```
 */
class Guests internal constructor(private val core: Mindoo) {
    /** Null: there are no links for guests. A tenant begins like that. */
    suspend fun access(): GuestAccess? = core.ask("guestAccess")
    /**
     * Whether members of the tenant can make links for guests, and with which limits. Null ends all links that there are.
     * For administrators.
     */
    suspend fun setAccess(access: GuestAccess?) {
        core.tell("setGuestAccess", "access" to access?.let { json.encodeToJsonElement(it) })
    }
    /**
     * To read one document as it is now, with its files. Later changes do not get into the copy. This syncs, so the guest can
     * use the link at once. [name] is what the guest sees before the PIN, such as who sent the link. The [pin] has at least 4
     * characters: send it another way than the link. [limit]: how often a guest can open it.
     */
    suspend fun createReadLink(database: String, id: String, name: String, pin: String, days: Int, limit: Int = 1): CreatedGuestLink =
        create(fieldsOf("kind" to "read", "database" to database, "id" to id), name, pin, days, limit)
    /**
     * To hand in documents with files, [limit] of them, which get into this database. Its name starts with `gfolders_`.
     * Besides the person at this device, [readers] can read them.
     */
    suspend fun createUploadLink(
        database: String, readers: List<String> = listOf(), name: String, pin: String, days: Int, limit: Int = 1,
    ): CreatedGuestLink = create(fieldsOf("kind" to "upload", "database" to database, "readers" to readers), name, pin, days, limit)
    private suspend fun create(about: JsonObject, name: String, pin: String, days: Int, limit: Int): CreatedGuestLink =
        core.ask("createGuestLink", "new" to fieldsOf("about" to about, "name" to name, "pin" to pin, "days" to days, "limit" to limit))
    /** Those that this person made, the latest first. */
    suspend fun links(): List<GuestLink> = core.ask("guestLinks")
    /** Asks the server. Null if it does not know the link. */
    suspend fun usage(link: GuestLink): GuestLinkUsage? = core.ask("guestLinkUse", "id" to link.id)
    /** The link does not work any more, also for somebody who has it open. What was handed in stays. This syncs. */
    suspend fun revoke(link: GuestLink) {
        core.tell("revokeGuestLink", "id" to link.id)
    }
    /** Also opens a link again that is locked after wrong ones. This syncs. */
    suspend fun setPin(link: GuestLink, pin: String) {
        core.tell("setGuestLinkPin", "id" to link.id, "pin" to pin)
    }

    /** For a guest. */
    companion object {
        /** What a link says before the PIN. [link] is what [createReadLink] returned, or a whole address with it after the `#`. */
        suspend fun read(link: String): GuestLinkInfo = json.decodeFromString(ask("read", "link" to link))
        /** The document with its files. Each time counts. Throws [GuestRefused] if the PIN is wrong. */
        suspend fun open(link: String, pin: String): GuestContent = json.decodeFromString(ask("open", "link" to link, "pin" to pin))
        /**
         * Hands in a document, which only the readers of the link can open, and returns its id. It has [type] in the field of
         * this name, and in `delivery` which link it came by.
         */
        suspend fun send(link: String, pin: String, type: String, fields: JsonObject, files: List<GuestFile> = listOf()): String =
            json.decodeFromString(ask("send", "link" to link, "pin" to pin, "kind" to type, "fields" to fields, "files" to json.encodeToJsonElement(files)))
        private suspend fun ask(what: String, vararg more: Pair<String, Any?>): String {
            val answer = inBackground { guest(fieldsOf("do" to what, *more).toString()) }
            if (answer.startsWith("""{"refused"""")) {
                val r: Refusal = json.decodeFromJsonElement(json.decodeFromString<JsonObject>(answer).getValue("refused"))
                throw GuestRefused(r.message, r.isLocked, r.attemptsLeft)
            }
            return answer
        }
    }
}
