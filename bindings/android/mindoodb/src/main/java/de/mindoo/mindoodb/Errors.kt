package de.mindoo.mindoodb

import uniffi.mindoodb_ffi.InternalException
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds

/** What a program can react to. The message of an exception is for people and says more. There may be more of them later. */
enum class ErrorKind(internal val key: String) {
    /** It opens nothing: neither the tenant on this device, nor the key of an administrator, nor a sheet for recovery. */
    WrongPassword("wrongPassword"),
    /** No server is set, or none was named. */
    NoServer("noServer"),
    /** The server or the other device cannot be reached, or the connection broke. Trying again later may help. */
    Network("network"),
    /** The server was reached, but failed or gave an answer that was not expected. */
    Server("server"),
    /** The server wants to be left alone for a while, see [retryAfter]. */
    RateLimited("rateLimited"),
    /** The rules of the tenant do not allow it. */
    AccessDenied("accessDenied"),
    /** The server does not let this device in: it does not know it, or not any more. Best treated like [Revoked]. */
    NotMember("notMember"),
    /** An administrator took the access away, and this device knows it from the directory. */
    Revoked("revoked"),
    /** An administrator had the tenant deleted from this device, and that is done. */
    Wiped("wiped"),
    /** Deleting would lose changes that are only on this device. */
    OnlyHere("onlyHere"),
    /** There is no such document, or nothing in it counts. */
    NotFound("notFound"),
    /** The document was deleted. */
    Deleted("deleted"),
    /** Something it needs has not been synced to this device yet. */
    NotHereYet("notHereYet"),
    /** Too large for this device or for the server. */
    TooLarge("tooLarge"),
    /** A newer version of the program wrote the data. */
    UpdateNeeded("updateNeeded"),
    /** A file is damaged, or encrypted with another key. */
    Damaged("damaged"),
    /** A file of this device cannot be read or written, for example because the disk is full. */
    Storage("storage"),
    /** An invitation or a guest's link is not good any more, or the PIN is wrong, see [attemptsLeft]. */
    LinkRefused("linkRefused"),
    /** Coming back after the loss of all devices does not work like this. */
    RecoveryRefused("recoveryRefused"),
    /** The call is wrong, for example a query or a formula. It is for whoever writes the program. */
    Invalid("invalid"),
    /** A mistake in MindooDB. */
    Bug("bug"),
    /** Anything else. */
    Other("other"),
    ;

    companion object {
        /**
         * What kind of failure this is, whatever was thrown: [Other] for what does not come from MindooDB.
         *
         * ```
         * try { team.sync() } catch (e: Exception) { if (ErrorKind.of(e) != ErrorKind.Network) throw e }
         * ```
         */
        fun of(e: Throwable): ErrorKind = when (e) {
            is MindooException -> e.kind
            is GuestRefused -> LinkRefused
            is InternalException -> Bug
            else -> Other
        }
    }
}

private val MindooException.failed get() = this as uniffi.mindoodb_ffi.MindooException.Failed
val MindooException.kind: ErrorKind get() = ErrorKind.entries.find { it.key == failed.kindName } ?: ErrorKind.Other
/** With [ErrorKind.RateLimited]: how long the server wants to be left alone, if it said so. */
val MindooException.retryAfter: Duration? get() = failed.wait?.seconds
/** With [ErrorKind.LinkRefused] after a wrong PIN: how many more may be wrong, if the server said so. */
val MindooException.attemptsLeft: Int? get() = failed.attemptsLeft?.toInt()
/** With [ErrorKind.LinkRefused]: there were too many wrong PINs. */
val MindooException.isLocked: Boolean get() = failed.isLocked
