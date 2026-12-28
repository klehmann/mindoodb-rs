package de.mindoo.mindoodb

import java.time.Instant
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Base64
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.JsonTransformingSerializer

// A field of a document knows more than JSON: numbers that add up what several people count, texts
// that merge, words that do not, dates and bytes.

private fun tagged(kind: String, value: JsonPrimitive) = JsonObject(mapOf("\$mindoo" to JsonPrimitive(kind), "value" to value))
/**
 * A word that is replaced as a whole, such as a status or an id. Other strings are texts, in which the
 * changes of several people come together letter by letter.
 */
fun atomic(value: String): JsonElement = tagged("atomic", JsonPrimitive(value))
/** A number that several people count up and down at the same time; see [Edits.add]. */
fun counter(value: Long = 0): JsonElement = tagged("counter", JsonPrimitive(value))
/** Fields of a document: `fieldsOf("title" to "Sea", "seen" to Instant.now(), "likes" to counter())`. */
fun fieldsOf(vararg fields: Pair<String, Any?>): JsonObject = JsonObject(fields.associate { (name, value) -> name to jsonOf(value) })
/** Of numbers, strings, yes/no, [Instant], [ByteArray], [FloatArray] for vectors, enums, lists and maps. */
fun jsonOf(value: Any?): JsonElement = when (value) {
    null -> JsonNull
    is JsonElement -> value
    is String -> JsonPrimitive(value)
    is Number -> JsonPrimitive(value)
    is Boolean -> JsonPrimitive(value)
    is Enum<*> -> atomic(value.name)
    is Instant -> tagged("timestamp", JsonPrimitive(value.toEpochMilli()))
    is ByteArray -> tagged("bytes", JsonPrimitive(Base64.getEncoder().encodeToString(value)))
    // What a model made of a text or a picture, for `Near` in a query.
    is FloatArray -> jsonOf(ByteBuffer.allocate(value.size * 4).order(ByteOrder.LITTLE_ENDIAN).apply { asFloatBuffer().put(value) }.array())
    is Iterable<*> -> JsonArray(value.map(::jsonOf))
    is Map<*, *> -> JsonObject(value.entries.associate { (k, v) -> k.toString() to jsonOf(v) })
    else -> throw IllegalArgumentException("${value::class} is no value of a document")
}

/** In a `@Serializable` class: `val status: Atomic = "open"`, replaced as a whole. */
typealias Atomic = @Serializable(AtomicSerializer::class) String
/** `val likes: Counter = 0`: what several people count adds up. To count, use [Edits.add]. */
typealias Counter = @Serializable(CounterSerializer::class) Long
/** `val due: Timestamp? = null` */
typealias Timestamp = @Serializable(TimestampSerializer::class) Instant
/** `val icon: Bytes`, for a few bytes. Larger ones are better off as a file of the document. */
typealias Bytes = @Serializable(BytesSerializer::class) ByteArray

/** For enums: `object StateSerializer : AtomicAs<State>(State.serializer())`. */
open class AtomicAs<T : Any>(of: KSerializer<T>) : JsonTransformingSerializer<T>(of) {
    override fun transformSerialize(element: JsonElement) =
        if (element is JsonPrimitive && element.isString) atomic(element.content) else element
}
object AtomicSerializer : AtomicAs<String>(String.serializer())
object CounterSerializer : JsonTransformingSerializer<Long>(Long.serializer()) {
    override fun transformSerialize(element: JsonElement) = tagged("counter", element as JsonPrimitive)
}
object TimestampSerializer : KSerializer<Instant> {
    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor("de.mindoo.mindoodb.Timestamp", PrimitiveKind.STRING)
    override fun serialize(encoder: Encoder, value: Instant) = encoder.encodeSerializableValue(JsonElement.serializer(), jsonOf(value))
    override fun deserialize(decoder: Decoder): Instant = Instant.parse(decoder.decodeString())
}
object BytesSerializer : KSerializer<ByteArray> {
    override val descriptor: SerialDescriptor = SerialDescriptor("de.mindoo.mindoodb.Bytes", JsonElement.serializer().descriptor)
    override fun serialize(encoder: Encoder, value: ByteArray) = encoder.encodeSerializableValue(JsonElement.serializer(), jsonOf(value))
    override fun deserialize(decoder: Decoder): ByteArray =
        // They come as numbers from 0 to 255.
        (decoder.decodeSerializableValue(JsonElement.serializer()) as JsonArray).let { l -> ByteArray(l.size) { (l[it] as JsonPrimitive).content.toInt().toByte() } }
}

/** A run of text, or with [type] `block` the beginning of a paragraph, heading, list item and so on, as Automerge has them. */
@Serializable data class Span(val type: String, val value: JsonElement, val marks: JsonObject? = null) {
    /** Empty for a block. */
    val text get() = (value as? JsonPrimitive)?.content ?: ""
    companion object {
        /** `Span.text("great", "bold" to true)` */
        fun text(text: String, vararg marks: Pair<String, Any?>) = Span("text", JsonPrimitive(text), if (marks.isEmpty()) null else fieldsOf(*marks))
        fun block(value: JsonObject) = Span("block", value)
    }
}
/** A text with its formatting, for an editor. [text] is without. */
@Serializable data class EditableText(val text: String, val spans: List<Span>, internal val version: String)

/** Where a value is inside of others: `at("rows", 0, "name")`. */
fun at(vararg path: Any): JsonArray = JsonArray(path.map(::jsonOf))

/**
 * What [Database.edit] does to a document, one step after the other. A field is its name, or [at]
 * a place inside. Places in texts count as in [String].
 */
class Edits internal constructor() {
    internal val steps = mutableListOf<JsonElement>()
    private fun step(what: String, field: JsonElement, vararg more: Pair<String, Any?>) { steps += fieldsOf("do" to what, "field" to field, *more) }

    fun set(field: String, value: Any?) = set(JsonPrimitive(field), value)
    fun set(field: JsonElement, value: Any?) = step("set", field, "value" to value)
    fun remove(field: String) = remove(JsonPrimitive(field))
    fun remove(field: JsonElement) = step("remove", field)

    /** Counts up, or down with a negative [amount]. Makes the counter if there is none. */
    fun add(field: String, amount: Long = 1) = add(JsonPrimitive(field), amount)
    fun add(field: JsonElement, amount: Long = 1) = step("add", field, "amount" to amount)

    /** At the end of a list. Makes the list if there is none. */
    fun append(field: String, vararg values: Any?) = append(JsonPrimitive(field), *values)
    fun append(field: JsonElement, vararg values: Any?) = step("insert", field, "values" to values.asList())
    fun insert(field: String, index: Int, vararg values: Any?) = insert(JsonPrimitive(field), index, *values)
    fun insert(field: JsonElement, index: Int, vararg values: Any?) = step("insert", field, "at" to index, "values" to values.asList())
    fun removeItems(field: String, index: Int, count: Int = 1) = removeItems(JsonPrimitive(field), index, count)
    fun removeItems(field: JsonElement, index: Int, count: Int = 1) = step("take", field, "at" to index, "count" to count)

    /** The text reads like this afterwards. Only what differs is stored, so it merges with what others write. */
    fun write(field: String, text: String) = write(JsonPrimitive(field), text)
    fun write(field: JsonElement, text: String) = step("write", field, "text" to text)
    fun writeSpans(field: String, spans: List<Span>) = writeSpans(JsonPrimitive(field), spans)
    fun writeSpans(field: JsonElement, spans: List<Span>) =
        step("writeSpans", field, "spans" to spans.map { json.encodeToJsonElement(Span.serializer(), it) })
    /** For an editor that knows what was typed where. */
    fun replaceText(field: String, index: Int, count: Int, text: String) = replaceText(JsonPrimitive(field), index, count, text)
    fun replaceText(field: JsonElement, index: Int, count: Int, text: String) =
        step("splice", field, "at" to index, "delete" to count, "insert" to text)
    /** Such as `"bold" to true`; `null` takes a mark away. */
    fun format(field: String, index: Int, count: Int, vararg marks: Pair<String, Any?>) = format(JsonPrimitive(field), index, count, *marks)
    fun format(field: JsonElement, index: Int, count: Int, vararg marks: Pair<String, Any?>) =
        step("format", field, "at" to index, "length" to count, "marks" to fieldsOf(*marks))
}
