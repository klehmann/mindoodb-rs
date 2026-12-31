package de.mindoo.mindoodb

import java.time.Instant
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flowOn
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.decodeFromJsonElement
import uniffi.mindoodb_ffi.LiveListener
import uniffi.mindoodb_ffi.Mindoo

/** What [LiveChannel.messages] brings. */
@Serializable data class LiveMessage(
    /** The name of the person, whose device signed it. */
    val from: String,
    val kind: String,
    val data: JsonElement,
    private val at: Long,
) {
    /** By the clock of the sender. */
    val date: Instant get() = Instant.ofEpochMilli(at)
    /** [data] as a class of yours. */
    inline fun <reified T> dataAs(): T = json.decodeFromJsonElement(data)
}

/** Messages to whoever uses a database right now, such as "is typing": see [Database.live]. */
class LiveChannel internal constructor(private val core: Mindoo, private val database: String, private val key: String?) {
    /**
     * Sends it to everyone who listens right now, also on other devices of the same person, but not to this app. [data] can
     * have about 8000 bytes as JSON, and a device can send 40 messages in ten seconds. Fails without a connection.
     */
    suspend inline fun <reified T> send(kind: String, data: T) = sendText(kind, json.encodeToString(data))
    suspend fun send(kind: String) = send<JsonElement>(kind, JsonNull)
    @PublishedApi internal suspend fun sendText(kind: String, data: String) {
        core.documents<JsonElement>(database, DocumentRequest("sendLive", key = key, kind = kind, data = json.parseToJsonElement(data)))
    }
    /** Every message, as long as somebody collects. It connects again by itself, but what was sent in between does not come any more. */
    val messages: Flow<LiveMessage> get() = callbackFlow {
        val subscription = core.followLive(database, key, object : LiveListener {
            override fun heard(message: String) { trySend(json.decodeFromString<LiveMessage>(message)) }
        })
        awaitClose { subscription.close() }
    }.buffer(1000).flowOn(Dispatchers.IO)
}
