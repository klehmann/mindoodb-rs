package de.mindoo.mindoodb

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter

/** Which documents: `(field("likes") gt 10) and (field("state") eq "open")`. */
class Filter internal constructor(internal val json: JsonObject) {
    /** The other side is a value, or a [field] as well. */
    infix fun eq(other: Any?) = operation("eq", this, other)
    infix fun neq(other: Any?) = operation("neq", this, other)
    infix fun lt(other: Any) = operation("lt", this, other)
    infix fun lte(other: Any) = operation("lte", this, other)
    infix fun gt(other: Any) = operation("gt", this, other)
    infix fun gte(other: Any) = operation("gte", this, other)
    infix fun and(other: Filter) = operation("and", this, other)
    infix fun or(other: Filter) = operation("or", this, other)
    operator fun not() = operation("not", this)
    /** Upper and lower case are the same. */
    infix fun contains(part: Any) = operation("contains", this, part)
    infix fun startsWith(start: Any) = operation("startsWith", this, start)
    infix fun endsWith(end: Any) = operation("endsWith", this, end)
    infix fun isOneOf(values: Iterable<Any?>) = operation("or", literal(false), *values.map { eq(it) }.toTypedArray())
    fun exists() = operation("exists", this)
    fun lowercase() = operation("lower", this)
}
private fun literal(value: Any?) = Filter(fieldsOf("kind" to "literal", "value" to when (value) {
    // As they are in the results.
    is Instant -> DateTimeFormatter.ofPattern("uuuu-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(ZoneOffset.UTC).format(value)
    is Enum<*> -> value.name
    else -> value
}))
private fun operation(op: String, vararg args: Any?) =
    Filter(fieldsOf("kind" to "operation", "op" to op, "args" to args.map { (it as? Filter ?: literal(it)).json }))
/** Of the document, also inside of others: `address.city`. */
fun field(path: String) = Filter(fieldsOf("kind" to "field", "path" to path))

class Sort private constructor(internal val json: JsonObject) {
    companion object {
        fun ascending(field: String) = Sort(fieldsOf("field" to field))
        fun descending(field: String) = Sort(fieldsOf("field" to field, "direction" to "descending"))
        /** The best first, for a query with `text`. */
        val relevance = Sort(fieldsOf("special" to "textScore", "direction" to "descending"))
        /** The nearest first, for a query with [Near]. It has this order anyway if no other one is given. */
        val nearness = Sort(fieldsOf("special" to "nearness", "direction" to "descending"))
    }
}
/**
 * The documents with the most similar vectors, of those that everything else in a query allows. What makes
 * the vectors is up to the app, such as a model with LiteRT or one on a server. [field] has a [FloatArray]
 * with as many numbers.
 */
class Near(field: String, vector: FloatArray, limit: Int = 100) {
    internal val json = fieldsOf("field" to field, "vector" to vector.toList(), "limit" to limit)
}

@PublishedApi internal fun queryOf(where: Filter?, sortBy: List<Sort>, text: String?, near: Near?, limit: Int?, offset: Int): JsonObject {
    val all: Map<String, JsonElement> = fieldsOf(
        "filter" to where?.json, "sortBy" to sortBy.map { it.json }, "text" to text?.let { fieldsOf("query" to it) }, "near" to near?.json, "limit" to limit, "offset" to offset,
    )
    return JsonObject(all.filterValues { it !is kotlinx.serialization.json.JsonNull })
}
/**
 * ```
 * val films = db.query<Film>(where = field("likes") gt 10, sortBy = listOf(Sort.descending("likes")), limit = 20)
 * ```
 * [text] searches for words, [near] for vectors; see [Database.enableSearch].
 */
suspend inline fun <reified T> Database.query(
    where: Filter? = null, sortBy: List<Sort> = emptyList(), text: String? = null, near: Near? = null, limit: Int? = null, offset: Int = 0,
): List<Doc<T>> = query(queryOf(where, sortBy, text, near, limit, offset))
/** The result now and after every change, for a list on the screen. */
inline fun <reified T> Database.observe(
    where: Filter? = null, sortBy: List<Sort> = emptyList(), text: String? = null, near: Near? = null, limit: Int? = null, offset: Int = 0,
): kotlinx.coroutines.flow.Flow<List<Doc<T>>> = observe(queryOf(where, sortBy, text, near, limit, offset))
