package de.mindoo.mindoodb

import java.time.Instant
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Acts for the person at this device, see [Database.asAgent]. Short labels, never prompts or contents.
 *
 * [via] is its way in, such as `mcp`, or the name of your program. [app]: the app whose [tool] it used. [runId]: the same
 * for all changes of one request, for [Database.agentRuns]. [confirmed]: the person agreed to this step before.
 */
@Serializable data class Agent(
    val via: String, val app: String? = null, val tool: String? = null, val model: String? = null, val runId: String? = null,
    val confirmed: Boolean = false,
)

/**
 * What the history index of a database knows, see [Database.setHistorySetup].
 *
 * [fields]: at most 32, such as `state` or `address.city`. [confirmed]: only what a server has received counts, at the time
 * when it did; otherwise it is what the devices said when they wrote. [coalesceSeconds]: changes of one person that are not
 * further apart are one. [coalesceAgentRuns]: the changes of one run of an agent are one. [retentionDays]: what ended before
 * is left out. [idPrefixes]: only documents whose ids start so, see [Database.create]; none means all.
 */
data class HistorySetup(
    val fields: List<String>, val confirmed: Boolean = false, val coalesceSeconds: Double = 0.0, val coalesceAgentRuns: Boolean = false,
    val retentionDays: Double? = null, val idPrefixes: List<String> = emptyList(),
)
@Serializable internal data class RawSetup(
    val fields: List<String> = emptyList(), val timeBasis: String = "author", val coalesceSeconds: Double = 0.0,
    val coalesceAgentRuns: Boolean = false, val retentionDays: Double? = null, val idPrefixes: List<String> = emptyList(),
)
/**
 * Whether the index knows the whole time that was asked for: not if it began later, see [HistorySetup.retentionDays], or if
 * a server has not received all yet.
 */
@Serializable enum class HistoryCoverage {
    @SerialName("full") FULL, @SerialName("partial") PARTIAL, @SerialName("building") BUILDING
}

/** When a value has to have been there. */
class HistoryTime private constructor(internal val json: JsonObject) {
    companion object {
        val all = HistoryTime(fieldsOf("all" to true))
        /** Right before. */
        fun asOf(date: Instant) = HistoryTime(fieldsOf("asOf" to date.toEpochMilli()))
        /** At some time from the first on, before the second. */
        fun fromTo(from: Instant, to: Instant) = of("fromTo", from, to)
        /** The same with the second. */
        fun between(from: Instant, to: Instant) = of("between", from, to)
        /** From beginning to end. */
        fun containedIn(from: Instant, to: Instant) = of("containedIn", from, to)
        private fun of(what: String, from: Instant, to: Instant) = HistoryTime(fieldsOf(what to span(from, to)))
    }
}
private fun span(from: Instant, to: Instant) = listOf(from.toEpochMilli(), to.toEpochMilli())
/**
 * A value of a field, and how long it was there. [by] set it; empty if the device is not known here. [author] is the key
 * that the device signs with.
 */
@Serializable data class HistoryRow(
    val docId: String, val field: String, val value: JsonElement, @SerialName("validFrom") private val from: Long,
    @SerialName("validTo") private val to: Long? = null, val by: String, val author: String, val agent: Agent? = null,
) {
    val validFrom: Instant get() = Instant.ofEpochMilli(from)
    /** Null: it is still there. */
    val validTo: Instant? get() = to?.let(Instant::ofEpochMilli)
}
/** [total]: on all pages. */
@Serializable data class HistoryRows(val rows: List<HistoryRow>, val total: Int, val coverage: HistoryCoverage)
/**
 * For how long a field had a value, over all documents: [count] times, in [docs] documents. Nine of ten were not longer than
 * [p90Ms].
 */
@Serializable data class ValueDuration(
    val value: JsonElement, val count: Int, val docs: Int, val totalMs: Long, val avgMs: Double, val minMs: Long, val maxMs: Long,
    val medianMs: Long, val p90Ms: Long,
)
@Serializable data class Durations(val values: List<ValueDuration>, val coverage: HistoryCoverage)
/**
 * How often a field went from one value to another. [from] is null if it had no value before. [avgAfterMs]: how long the
 * value before had been there.
 */
@Serializable data class Transition(val from: JsonElement? = null, val to: JsonElement, val count: Int, val avgAfterMs: Double? = null)
@Serializable data class Transitions(val transitions: List<Transition>, val coverage: HistoryCoverage)

/** Weeks begin on Monday. */
class Bucket private constructor(internal val json: JsonPrimitive) {
    companion object {
        val day = Bucket(JsonPrimitive("day"))
        val week = Bucket(JsonPrimitive("week"))
        val month = Bucket(JsonPrimitive("month"))
        val quarter = Bucket(JsonPrimitive("quarter"))
        val year = Bucket(JsonPrimitive("year"))
        fun milliseconds(count: Long) = Bucket(JsonPrimitive(count))
    }
}
/**
 * [label] is such as `2026-01`, [key] the value of `groupBy`. [count]: how many documents there were at the end.
 */
@Serializable data class TrendPoint(
    @SerialName("start") private val from: Long, @SerialName("end") private val to: Long, val label: String, val key: JsonElement,
    val count: Int, val totals: JsonObject,
) {
    val start: Instant get() = Instant.ofEpochMilli(from)
    val end: Instant get() = Instant.ofEpochMilli(to)
}
/** Has no points for times and groups without documents. */
@Serializable data class Trend(val points: List<TrendPoint>, val coverage: HistoryCoverage)

/** What [Database.changeStats] counts by. [AUTHOR] has the names of people, [AGENT] is `agent` or `user`. */
enum class ChangesBy(internal val json: String) {
    AUTHOR("_author"), DOCUMENT("docId"), FIELD("field"), AGENT("_agent"), APP("_app"), TOOL("_tool"), RUN("_runId")
}
/** [changes]: how often a field got another value. [sets]: the same with the first value of a field. */
@Serializable data class ChangeStat(val key: String, val changes: Int, val sets: Int)
/** The most changed first. */
@Serializable data class ChangeStats(val stats: List<ChangeStat>, val coverage: HistoryCoverage)

/** [fields] are all that it changed, also those that are not in the setup. */
@Serializable data class AgentRunDocument(
    val docId: String, @SerialName("from") private val first: Long, @SerialName("to") private val last: Long, val fields: List<String>,
    val tools: List<String>, val entries: Int,
) {
    val from: Instant get() = Instant.ofEpochMilli(first)
    val to: Instant get() = Instant.ofEpochMilli(last)
}
/**
 * What an agent did on one request, for [by]. [runId] is null for a change without one, which is a run of its own. [author]
 * is the key that the device signs with, [entries] how many changes there are. [confirmed]: the person agreed to each of them.
 */
@Serializable data class AgentRun(
    val runId: String? = null, @SerialName("from") private val first: Long, @SerialName("to") private val last: Long, val by: String,
    val author: String, val via: String, val app: String? = null, val model: String? = null, val tools: List<String>, val entries: Int,
    val confirmed: Boolean, val docs: List<AgentRunDocument>,
) {
    val from: Instant get() = Instant.ofEpochMilli(first)
    val to: Instant get() = Instant.ofEpochMilli(last)
}
/** The last one first. [next] is for `after`, if there are more. */
@Serializable data class AgentRuns(val runs: List<AgentRun>, @SerialName("nextCursor") val next: String? = null, val coverage: HistoryCoverage)

/**
 * A signed change as it is kept, without its content. [kind] is such as `doc_create`, `doc_change` or `doc_delete`. [by] is
 * empty if the device is not known here, and [author] the key that it signed with. It builds on the entries in [dependsOn].
 * [size]: bytes of the content.
 */
@Serializable data class Entry(
    val id: String, val docId: String, val kind: String, private val at: Long, @SerialName("receivedAt") private val received: Long? = null,
    val by: String, val author: String, val dependsOn: List<String>, val size: Long,
) {
    /** What the device said when it wrote. */
    val date: Instant get() = Instant.ofEpochMilli(at)
    /** When a server received it, with its signature. Null: no server has it yet, as far as is known here. */
    val receivedAt: Instant? get() = received?.let(Instant::ofEpochMilli)
}
/** [next] is for `since` in the next call; with [more] there are more right now. */
@Serializable data class Entries(val entries: List<Entry>, val next: String, val more: Boolean)

/** Without what is not given. */
internal fun given(vararg query: Pair<String, Any?>) = JsonObject(fieldsOf(*query).filterValues { it !is JsonNull })
/** From the first moment on, before the second. */
internal fun within(from: Instant, to: Instant, where: Filter?, idPrefix: String?, vararg more: Pair<String, Any?>) =
    given("range" to span(from, to), "filter" to where?.json, "idPrefix" to idPrefix, *more)
internal fun markOf(agent: Agent) = given(
    "kind" to "agent", "via" to agent.via, "app" to agent.app, "tool" to agent.tool, "model" to agent.model, "runId" to agent.runId,
    "confirmed" to agent.confirmed,
)
