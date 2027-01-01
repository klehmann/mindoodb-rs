package de.mindoo.mindoodb

import java.io.File
import java.io.InputStream
import java.time.Instant
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import uniffi.mindoodb_ffi.FileReader
import uniffi.mindoodb_ffi.FileWriter
import uniffi.mindoodb_ffi.Mindoo

@PublishedApi internal val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }

/**
 * A document in the result of a query. [nearness], for [Near]: 1 has the same direction, 0 has nothing to
 * do with it. [distance], for [Geo.around]: meters to the point. [includes] has the documents of `include`, by the
 * names there: a row, null or a list of rows, each with `docId` and `fields`. [related] has the numbers of `related`.
 */
@Serializable data class Doc<T>(
    @SerialName("docId") val id: String, val fields: T, val nearness: Double? = null, val distance: Double? = null,
    val includes: JsonObject? = null, val related: JsonObject? = null,
)
@Serializable @PublishedApi internal data class Rows<T>(val rows: List<Doc<T>>)
@Serializable data class Hit(@SerialName("docId") val id: String, val score: Double)
/** [fields] are null if it was deleted, or if its key is not here. */
@Serializable data class ChangedDocument<T>(@SerialName("docId") val id: String, val deleted: Boolean, private val at: Long, val fields: T? = null) {
    val date: Instant get() = Instant.ofEpochMilli(at)
}
/** [next] is for `since` in the next call; with [more] there are more right now. */
@Serializable data class ChangedDocuments<T>(val docs: List<ChangedDocument<T>>, val next: String, val more: Boolean)
/** What [Database.changeAll] did, by id. [skipped] are those that are missing, deleted, or encrypted with a key that is not here. */
@Serializable data class BulkChange(val changed: List<String>, val skipped: List<String>)
/** A file of a document. */
@Serializable data class Attachment(@SerialName("attachmentId") val id: String, val fileName: String, val mimeType: String, val size: Long)
/** A change of a document. [by] is empty if the device is not known here. [agent] wrote it for them, see [Database.asAgent]. */
@Serializable data class Change(
    val id: String, val kind: String, private val at: Long, val by: String, val deleted: Boolean, @SerialName("attribution") val agent: Agent? = null,
) {
    val date: Instant get() = Instant.ofEpochMilli(at)
}
/** [next]: where the next page starts. */
@Serializable data class History(val changes: List<Change>, val next: Int?)

/** Of a view, for [ViewPage.toggled]. */
@Serializable data class EntryId(val origin: String, val id: String)
/** Which rows of a view. */
@Serializable data class ViewPage(
    /** The categories somebody opened, or with [allOpen] those they closed. */
    val toggled: Set<EntryId> = emptySet(),
    val allOpen: Boolean = false,
    /** Also open are the categories of so many levels. */
    val openLevels: Int = 0,
    /** Only what is below this category, such as `Spain\\Madrid`. No rows if there is none. */
    val category: String? = null,
    /**
     * Of what is directly below [category], or at the top, only those with this value: that of a category,
     * or of a document in the first sorted column. Texts compare without case and accents, dates are
     * texts such as `2026-01-31T00:00:00.000Z`.
     */
    val key: JsonElement? = null,
    /** The same with all values from [from] to [to]. */
    val from: JsonElement? = null,
    val to: JsonElement? = null,
    /** The same with all that start so. */
    val startsWith: String? = null,
    /** Only these documents and the categories they are in, whose totals stay those of all. */
    val ids: List<String>? = null,
    /** [ViewRows.next] of the page before. */
    val after: String? = null,
    val count: Int = 50,
    /** What the view shows already, without reading what changed since: while [Database.viewUpdates] fills it. */
    val asIs: Boolean = false,
)
/** How far a view is. */
@Serializable data class ViewProgress(
    val phase: Phase,
    /** Which source of the view, or while documents are read, their database. */
    val source: String,
    /** Documents of this phase, over all calls until the view is complete. */
    val processed: Int,
    val total: Int,
    /** The view is complete. */
    val done: Boolean,
) {
    @Serializable enum class Phase {
        /** Reading the fields of new and changed documents. */
        @SerialName("summary") SUMMARY,
        /** Reading their words, for a view with a search. */
        @SerialName("fulltext") FULLTEXT,
        /** Making the rows. */
        @SerialName("view") VIEW,
    }
}
@Serializable data class ViewRow(
    /** The database of a document, unless the design has another name for it. */
    val origin: String,
    /** Of the document, or of the category. */
    val id: String,
    val isCategory: Boolean,
    val isOpen: Boolean,
    val level: Int,
    /** Such as `2.1.4` */
    val place: String,
    /** Of a category. */
    val value: JsonElement? = null,
    val values: JsonObject,
    val totals: Map<String, Double> = emptyMap(),
    val children: Int,
    val descendants: Int,
    /** How many rows are on its level, with itself. */
    val siblings: Int,
    /** The values of the categories around it, and its own. */
    val path: List<JsonElement>,
    /** From a [ViewNavigator]. */
    val isSelected: Boolean? = null,
    /** From a [MergedList], for [MergedList.goToCursor]. */
    val cursor: String? = null,
) {
    val entry get() = EntryId(origin, id)
}
@Serializable data class ViewRows(val rows: List<ViewRow>, val next: String?)

private const val PIECE = 256 * 1024

/** A file that is open. It stays as it is now, whatever happens to its document. */
class ReadableFile internal constructor(
    /** The generated interface, whose calls wait: for players that read on a thread of their own. */
    val core: FileReader,
) : AutoCloseable {
    val size: Long get() = core.size().toLong()
    /** At most [count] bytes from [start] on: fewer at the end of the file, none behind it. */
    suspend fun read(start: Long, count: Int): ByteArray = inBackground { core.read(start.toULong(), count.toULong()) }
    /** The rest of the file from [start] on, read as fast as somebody takes the pieces. */
    fun pieces(start: Long = 0): Flow<ByteArray> = flow {
        var at = start
        while (true) {
            val piece = read(at, PIECE)
            if (piece.isEmpty()) break
            at += piece.size
            emit(piece)
        }
    }
    override fun close() = core.close()
}
/** The content of a stream, which is opened in the background and closed at the end. */
fun piecesOf(open: () -> InputStream): Flow<ByteArray> = flow {
    open().use {
        val buffer = ByteArray(PIECE)
        while (true) {
            val n = it.read(buffer)
            if (n < 0) break
            emit(buffer.copyOf(n))
        }
    }
}.flowOn(Dispatchers.IO)

/** One database of a tenant. */
class Database internal constructor(@PublishedApi internal val core: Mindoo, val name: String) {
    /**
     * Messages to whoever uses this database right now, such as "is typing" or who looks at what. The server passes them on
     * encrypted, and nobody keeps them: what has to last belongs in a document. With [key], one of [Tenant.keys], only those
     * get them who listen with the same one.
     *
     * ```
     * val live = team["chat"].live()
     * launch { live.messages.collect { println("${it.from} ${it.kind} ${it.data}") } }
     * live.send("typing", mapOf("room" to "lobby"))
     * ```
     */
    fun live(key: String? = null): LiveChannel = LiveChannel(core, name, key)
    /** The same among the readers of this document, such as the members of a chat, see [createWithReadersOf]. */
    fun liveAmongReadersOf(id: String): LiveChannel = LiveChannel(core, name, "\$sealed:$id")

    // ---- documents

    /** Returns the id of the new document. */
    suspend inline fun <reified T : Any> create(fields: T): String = inBackground { core.createDoc(name, json.encodeToString(fields)) }
    /** Null if there is no such document. */
    suspend inline fun <reified T : Any> document(id: String): T? = inBackground { core.doc(name, id)?.let { json.decodeFromString<T>(it) } }
    /** Sets these fields and leaves the others alone. `null` takes one away. */
    suspend fun update(id: String, fields: JsonObject) = inBackground { core.updateDoc(name, id, fields.toString()) }
    /**
     * Several changes as one, all or nothing:
     * ```
     * films.edit(id) {
     *     set("title", "The Sea")
     *     add("likes")
     *     append("tags", "blue")
     * }
     * ```
     * [since] is the text that was on the screen: what others wrote in the meantime stays.
     */
    suspend fun edit(id: String, since: EditableText? = null, change: Edits.() -> Unit) {
        val steps = JsonArray(Edits().apply(change).steps).toString()
        inBackground { core.editDoc(name, id, steps, since?.version) }
    }
    /** A text to be edited. Null if there is no such document. */
    suspend fun text(id: String, field: String): EditableText? = text(id, JsonPrimitive(field))
    suspend fun text(id: String, field: JsonElement): EditableText? =
        inBackground { core.text(name, id, field.toString())?.let { json.decodeFromString<EditableText>(it) } }
    /** Changes in the format of `applyDocumentUpdate` of the TypeScript variant. [edit] is easier. */
    suspend fun change(id: String, update: JsonObject) = inBackground { core.changeDoc(name, id, update.toString()) }
    /**
     * The same for many documents, by id, much faster than one by one. They are written in parts, in this order; of a part
     * where one fails nothing is written.
     */
    suspend fun changeAll(updates: List<Pair<String, JsonObject>>): BulkChange = inBackground {
        val all = JsonArray(updates.map { (id, update) -> JsonObject(mapOf("id" to JsonPrimitive(id), "update" to update)) })
        json.decodeFromString<BulkChange>(core.changeDocs(name, all.toString()))
    }
    suspend fun delete(id: String) = inBackground { core.deleteDoc(name, id) }
    suspend fun undelete(id: String) = inBackground { core.undeleteDoc(name, id) }
    /** The same for many documents, written like in [changeAll]. Skipped are also those that are not deleted. */
    suspend fun undeleteAll(ids: List<String>): BulkChange = inBackground {
        json.decodeFromString<BulkChange>(core.undeleteDocs(name, JsonArray(ids.map { JsonPrimitive(it) }).toString()))
    }
    /**
     * Whether the person at this device may do it, without doing it: for a button that is missing otherwise.
     * [AccessOperation.CREATE] with the fields, others with the id of the document, [AccessOperation.CHANGE] also with the
     * fields that change. Without them it is about any document, and rules with conditions are left out.
     */
    suspend fun can(what: AccessOperation, id: String? = null, fields: JsonObject? = null): Boolean =
        core.ask(ManageRequest("can", database = name, operation = what, id = id, fields = fields))

    // ---- who may read

    /**
     * A document that only [readers] and the person at this device can read, not even the administrator. They are people
     * of the tenant, by their names. Returns its id.
     */
    suspend inline fun <reified T : Any> create(fields: T, readers: List<String>): String = createFor(json.encodeToString(fields), readers)
    @PublishedApi internal suspend fun createFor(fields: String, readers: List<String>): String =
        core.documents(name, DocumentRequest("create", fields = json.decodeFromString(fields), readers = readers))
    /** A document that only those can read who have this key, see [Tenant.keys]. Returns its id. */
    suspend inline fun <reified T : Any> create(fields: T, key: String): String = createKeyed(json.encodeToString(fields), key)
    @PublishedApi internal suspend fun createKeyed(fields: String, key: String): String =
        core.documents(name, DocumentRequest("create", fields = json.decodeFromString(fields), key = key))
    /**
     * A document whose id starts with [idPrefix] and `_`: small letters and digits, a letter first, at most ten. For databases
     * with several kinds of documents, see `idPrefix` of [query]. With [readers] or a [key] as above. Returns its id.
     */
    suspend inline fun <reified T : Any> create(fields: T, idPrefix: String, readers: List<String>? = null, key: String? = null): String =
        createNamed(json.encodeToString(fields), idPrefix, readers, key)
    @PublishedApi internal suspend fun createNamed(fields: String, idPrefix: String, readers: List<String>?, key: String?): String =
        core.documents(name, DocumentRequest("create", fields = json.decodeFromString(fields), readers = readers, key = key, idPrefix = idPrefix))
    /**
     * A document that the readers of another one can read, now and later: who comes to `group` can read it, too, and
     * who is taken from there cannot read what comes. So the members of a chat are the readers of one document, and
     * every message is a document with them. Only for those who can read `group` themselves. Returns its id.
     */
    suspend inline fun <reified T : Any> createWithReadersOf(group: String, fields: T, idPrefix: String? = null): String =
        createInGroup(group, json.encodeToString(fields), idPrefix)
    @PublishedApi internal suspend fun createInGroup(group: String, fields: String, idPrefix: String?): String =
        core.documents(name, DocumentRequest("create", fields = json.decodeFromString(fields), readersOf = group, idPrefix = idPrefix))
    /** The document that it has its readers from, see `createWithReadersOf`. Null if it has none. */
    suspend fun readersOf(id: String): String? = core.documents(name, DocumentRequest("readersOf", id))
    /** Null if everybody can read it who can read the database. */
    suspend fun readers(id: String): List<Reader>? = core.documents(name, DocumentRequest("readers", id))
    /** They can read all of it from now on, with its history and files. Only for documents that have readers. */
    suspend fun addReaders(id: String, vararg names: String) = order(DocumentRequest("addReaders", id, readers = names.toList()))
    /**
     * They can read what is written from now on. For a document that others have their readers from, such as that of a
     * chat: they cannot open the older messages. Of `id` itself they can read everything, as it is a part of how
     * documents are kept, so this does not hide what a single document said before. `revealHistory` shows them the
     * rest.
     */
    suspend fun addReadersWithoutHistory(id: String, vararg names: String) =
        order(DocumentRequest("addReaders", id, readers = names.toList(), withoutHistory = true))
    /**
     * For those who came with `addReadersWithoutHistory`: they can read what was written before, too. That cannot be
     * taken back.
     */
    suspend fun revealHistory(id: String, vararg names: String) = order(DocumentRequest("revealHistory", id, readers = names.toList()))
    /** What is written from now on has a new key, for the same readers. `removeReaders` does that by itself. */
    suspend fun renewReadersKey(id: String) = order(DocumentRequest("renewReadersKey", id))
    /**
     * After several people changed the readers at the same time, offline for example: makes sure that exactly those on
     * the list can read what comes. Returns whether there was something to do. Any reader can call it, as often as they
     * like.
     */
    suspend fun repairReaders(id: String): Boolean = core.documents(name, DocumentRequest("repairReaders", id))
    /** They keep what they have, but cannot read what is written from now on. */
    suspend fun removeReaders(id: String, vararg names: String) = order(DocumentRequest("removeReaders", id, readers = names.toList()))
    private suspend fun order(request: DocumentRequest) { core.documents<JsonElement>(name, request) }

    // ---- copies

    /**
     * Copies a document into this or another database, also one of another tenant that is open. Returns the id of the
     * copy. [keepId]: if it is there already, both are merged. [history]: with all changes, and not only as it is now.
     * [readers]: as in [create].
     */
    suspend fun copy(id: String, to: Database, keepId: Boolean = false, history: Boolean = false, readers: List<String>? = null): String =
        core.documents(name, DocumentRequest("copy", id, readers = readers, to = to.name, tenant = to.core.tenantId(), sameId = keepId, history = history))
    /** Documents with their history and files, for a file of your own. It is not encrypted: whoever has it can read them. */
    suspend fun exportDocuments(ids: List<String>): ByteArray = inBackground { core.exportDocs(name, ids) }
    /** Takes in what [exportDocuments] returned and returns the ids. What is there already is merged with it. */
    suspend fun importDocuments(archive: ByteArray): List<String> = inBackground { core.importDocs(name, archive) }

    // ---- earlier, and at the same time

    /**
     * The database as it was, only for reading. Dates are what the devices said when they wrote; with [confirmed] only
     * what a server had received by then counts.
     */
    fun asOf(date: Instant, confirmed: Boolean = false) = Database(core, "past${if (confirmed) ".trusted" else ""}:${date.toEpochMilli()}/$name")
    /** Fields that nobody has decided about yet. Setting such a field decides. Texts and counters merge and have none. */
    suspend fun conflicts(id: String): List<Conflict> = core.documents(name, DocumentRequest("conflicts", id))

    // ---- words in files

    /**
     * Asks the app for the words in files it has not read yet, such as PDFs, so that [search] finds them. For databases
     * with `enableSearch(files = true)`, before searching or after a sync. [text] returns null if there is nothing to
     * read. If it fails, the file comes again the next time; returns how many those are.
     */
    suspend fun readFiles(text: suspend (UnreadFile) -> String?): Int {
        var after = ""
        var left = 0
        while (true) {
            val files: List<UnreadFile> = core.documents(name, DocumentRequest("unreadFiles", after = after, limit = 50))
            after = files.lastOrNull()?.id ?: return left
            for (file in files) {
                try {
                    order(DocumentRequest("takeFileText", file = file.id, text = text(file)))
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    left++
                }
            }
        }
    }

    // ---- queries

    /**
     * As `queryDocuments` of the TypeScript variant, with `filter`, `sortBy`, `limit`, `include`,
     * `related` and `text`.
     */
    suspend inline fun <reified T> query(query: JsonObject): List<Doc<T>> =
        inBackground { json.decodeFromString<Rows<T>>(core.query(name, query.toString())).rows }
    /** The result now and after every change, for a list on the screen. */
    inline fun <reified T> observe(query: JsonObject): Flow<List<Doc<T>>> = changesAndNow(query).map { query<T>(query) }
    @PublishedApi internal fun changesAndNow(query: JsonObject): Flow<Unit> =
        changes(andNow = true) { core.watchQuery(name, query.toString(), it) }
    /** Something changed, here or by a sync. */
    val changes: Flow<Unit> get() = changes { core.watch(name, it) }
    /**
     * The documents that changed since the last time, each once and as it is now, to keep something else up
     * to date, such as a search index of the system or a server of your own. Keep `next` for the next time;
     * it is only good for the database on this device. Without [since] all documents come.
     */
    suspend inline fun <reified T : Any> changedDocuments(since: String? = null, limit: Int = 200): ChangedDocuments<T> =
        inBackground { json.decodeFromString(core.changesSince(name, since, limit.coerceAtLeast(1).toUInt())) }
    /** Totals by groups. */
    suspend fun aggregate(query: JsonObject): JsonObject = inBackground { json.decodeFromString(core.aggregate(name, query.toString())) }
    /**
     * A page of documents below categories. [design] is as in `queryView` of the TypeScript variant.
     * The rows stay on this device, so the next time only reads what changed. Views that nobody asks
     * for any more go by themselves.
     */
    suspend fun view(design: JsonObject, page: ViewPage = ViewPage()): ViewRows =
        inBackground { json.decodeFromString(core.view(name, design.toString(), json.encodeToString(page))) }
    /**
     * Brings a view up to date for about so many milliseconds and tells how far it is. The next call goes on
     * from there, also after a restart, so an app can fill a large view in between other things. Each call does
     * something, even with no time at all, and it looks at the clock after every 8 documents. It cannot stop
     * while it scores the hits of a search, reads the folders, copies the rows for a draft or writes down what
     * it did. [view] completes the view, unless its page says `asIs`.
     */
    suspend fun updateView(design: JsonObject, milliseconds: Int = 50): ViewProgress =
        inBackground { json.decodeFromString(core.updateView(name, design.toString(), milliseconds.coerceAtLeast(0).toUInt())) }
    /** The same until the view is complete. It stops when nobody collects it any more. */
    fun viewUpdates(design: JsonObject, milliseconds: Int = 50): Flow<ViewProgress> = flow {
        do {
            val step = updateView(design, milliseconds)
            emit(step)
        } while (!step.done)
    }
    /** The page now and after every change, for a list on the screen. */
    fun observeView(design: JsonObject, page: ViewPage = ViewPage()): Flow<ViewRows> =
        changes(andNow = true) { core.watchView(name, design.toString(), it) }.map { view(design, page) }
    /**
     * To go through a view step by step. [category]: only what is below it; it may also come later. [ids]: only these
     * documents and the categories they are in.
     */
    suspend fun navigate(design: JsonObject, category: String? = null, only: ViewNavigator.Only? = null, ids: List<String>? = null): ViewNavigator {
        val options = fieldsOf("category" to category, "only" to only?.word, "ids" to ids)
        return inBackground { ViewNavigator(core.walk(name, design.toString(), options.toString())) }
    }
    /** The documents of several categories as one list, sorted as in the view: `listOf(listOf("Spain"), listOf("France", "Paris"))`. */
    suspend fun merge(design: JsonObject, categories: List<List<Any?>>, ids: List<String>? = null): MergedList {
        val options = fieldsOf("merge" to categories, "ids" to ids)
        return inBackground { MergedList(core.walk(name, design.toString(), options.toString())) }
    }
    /** Fields inside of others that queries can ask for on this device, such as `address.city`; the others are
     *  always there. [indexes] make queries fast in databases with very many documents, each for an order or
     *  for places: `listOf(listOf("state", "date"), listOf("lat", "lng"))`. To be said at each start. */
    suspend fun enableQueries(vararg fields: String, indexes: List<List<String>> = emptyList()) =
        inBackground { core.setFields(name, fieldsOf("include" to fields.toList(), "indexes" to indexes).toString()) }
    /** Which fields can be searched on this device; none stands for all. To be said at each start.
     *  [vectors] are fields for [Near]. Without others only these are searched. [files]: also the words in files,
     *  which the app reads with [readFiles]. */
    suspend fun enableSearch(vararg fields: String, vectors: List<String> = emptyList(), files: Boolean = false) = inBackground {
        core.setSearch(name, fieldsOf("include" to fields.toList(), "vectors" to vectors, "attachments" to files, "enabled" to files).toString())
    }
    /** The best documents first. */
    suspend fun search(words: String, limit: Int = 50): List<Hit> =
        inBackground { json.decodeFromString(core.search(name, words, limit.coerceAtLeast(1).toUInt())) }

    // ---- history

    /** Changes of a document, the oldest first. */
    suspend fun history(id: String, from: Int = 0, limit: Int = 50): History =
        inBackground { json.decodeFromString(core.history(name, id, from.toUInt(), limit.toUInt())) }
    /** The document as it was after a change. */
    suspend inline fun <reified T : Any> documentAfter(id: String, change: Change): T? =
        inBackground { core.docAfter(name, id, change.id)?.let { json.decodeFromString<T>(it) } }
    /** The document reads as it did after a change. What came in between stays in its history. */
    suspend fun restore(id: String, change: Change) = inBackground { core.restoreDoc(name, id, change.id) }

    /**
     * The same database for an agent that acts for the person at this device: all that is written with it says so, also files
     * and what is deleted. Others see it in the [history]. Works with a database of a draft, too. It says what your program
     * claims; the signature is still that of this device.
     * ```
     * deals.asAgent(Agent("mcp", model = "large-1", runId = run)).update(id, fieldsOf("state" to "won"))
     * ```
     */
    fun asAgent(agent: Agent) = Database(core, "agent:${markOf(agent)}/$name")

    // ---- history of all documents

    /** Null if there is no history index. */
    suspend fun historySetup(): HistorySetup? = core.documents<RawSetup?>(name, DocumentRequest("historySetup"))?.run {
        HistorySetup(fields, timeBasis == "trusted", coalesceSeconds, coalesceAgentRuns, retentionDays, idPrefixes)
    }
    /**
     * Says which fields have a history index, for everybody and also for what was written before: each device builds its own
     * when somebody asks. What follows here needs it. Null removes it.
     */
    suspend fun setHistorySetup(setup: HistorySetup?) = order(DocumentRequest("setHistorySetup", setup = setup?.run {
        RawSetup(fields, if (confirmed) "trusted" else "author", coalesceSeconds, coalesceAgentRuns, retentionDays, idPrefixes)
    }))
    private suspend inline fun <reified T> ask(what: String, query: JsonObject): T = core.documents(name, DocumentRequest(what, query = query))
    /**
     * The values that fields had, with who set them and how long they were there. Without [fields] all of the setup. [where] is
     * about the document when the value was set, and knows only the fields of the setup. [byAgent]: only what an agent set, or
     * only the rest.
     */
    suspend fun queryHistory(
        time: HistoryTime = HistoryTime.all, docId: String? = null, fields: List<String>? = null, where: Filter? = null, idPrefix: String? = null,
        byAgent: Boolean? = null, newestFirst: Boolean = false, limit: Int? = null, offset: Int = 0,
    ): HistoryRows = ask("queryHistory", given(
        "time" to time.json, "docId" to docId, "fields" to fields, "filter" to where?.json, "idPrefix" to idPrefix, "agent" to byAgent,
        "direction" to if (newestFirst) "descending" else "ascending", "limit" to limit, "offset" to offset,
    ))
    /**
     * What agents did, one entry for each request. Finds those that were marked with [asAgent]. [from] counts, [to] not any
     * more. [limit] is at most 1000, and [after] the `next` of the page before.
     */
    suspend fun agentRuns(
        from: Instant? = null, to: Instant? = null, docId: String? = null, idPrefix: String? = null, via: String? = null, app: String? = null,
        limit: Int = 100, after: String? = null,
    ): AgentRuns {
        // The first and the last moment that dates have everywhere.
        val end = 8_640_000_000_000_000
        val range = if (from == null && to == null) null else listOf(from?.toEpochMilli() ?: -end, to?.toEpochMilli() ?: end)
        return ask("agentRuns", given(
            "range" to range, "docId" to docId, "idPrefix" to idPrefix, "via" to via, "app" to app, "limit" to limit, "after" to after,
        ))
    }
    /** For how long the field had each of its values. */
    suspend fun durations(field: String, from: Instant, to: Instant, where: Filter? = null, idPrefix: String? = null): Durations =
        ask("durations", within(from, to, where, idPrefix, "field" to field))
    /** From which value to which others the field went. */
    suspend fun transitions(field: String, from: Instant, to: Instant, where: Filter? = null, idPrefix: String? = null): Transitions =
        ask("transitions", within(from, to, where, idPrefix, "field" to field))
    /**
     * How many documents there were at the end of each day, week or longer. [utcOffsetMinutes] says where days begin: 60 for one
     * hour ahead of UTC. [totals] by name, as in [aggregate]: `fieldsOf("sum" to fieldsOf("op" to "sum", "field" to "amount"))`.
     */
    suspend fun trend(
        bucket: Bucket, from: Instant, to: Instant, where: Filter? = null, idPrefix: String? = null, groupBy: String? = null,
        totals: JsonObject = JsonObject(emptyMap()), utcOffsetMinutes: Int = 0,
    ): Trend = ask("trend", within(
        from, to, where, idPrefix, "bucket" to bucket.json, "groupBy" to groupBy, "totals" to totals, "utcOffsetMinutes" to utcOffsetMinutes,
    ))
    /** How often fields were changed. Without [fields] all of the setup. */
    suspend fun changeStats(
        by: ChangesBy, from: Instant, to: Instant, fields: List<String>? = null, where: Filter? = null, idPrefix: String? = null, limit: Int? = null,
    ): ChangeStats = ask("changeStats", within(from, to, where, idPrefix, "groupBy" to by.json, "fields" to fields, "limit" to limit))
    /**
     * The signed changes that came to this device since the last time, in the order they came, for a log or a check of your
     * own. Keep `next` for the next time; it is only good for the database on this device. One comes again when a server has
     * confirmed it, now with [Entry.receivedAt].
     */
    suspend fun scanEntries(since: String? = null, limit: Int = 200): Entries =
        core.documents(name, DocumentRequest("scanEntries", limit = limit.coerceAtLeast(1), since = since))

    // ---- files

    suspend fun files(id: String): List<Attachment> = inBackground { json.decodeFromString(core.files(name, id)) }
    /** Of any size. Returns the id of the file. */
    suspend fun addFileFrom(id: String, file: File, mimeType: String, fileName: String = file.name): String =
        inBackground { core.addFileFrom(name, id, fileName, mimeType, file.path) }
    suspend fun addFile(id: String, bytes: ByteArray, mimeType: String, fileName: String): String =
        inBackground { core.addFile(name, id, fileName, mimeType, bytes) }
    suspend fun readFile(id: String, file: String): ByteArray = inBackground { core.file(name, id, file) }
    /** Bytes [start] until [end]. */
    suspend fun readFileRange(id: String, file: String, start: Long, end: Long): ByteArray =
        inBackground { core.fileRange(name, id, file, start.toULong(), end.toULong()) }
    /** For reading here and there, or piece by piece. */
    suspend fun openFile(id: String, file: String): ReadableFile = inBackground { ReadableFile(core.openFile(name, id, file)) }
    /**
     * Adds a file that comes piece by piece, from a camera or the network. If [pieces] breaks off,
     * nothing of it stays. For an `InputStream` there is [piecesOf].
     */
    suspend fun addFileStream(id: String, pieces: Flow<ByteArray>, mimeType: String, fileName: String): String =
        upload(pieces) { core.writeFile(name, id, fileName, mimeType) }
    /**
     * More at the end of a file. There is no other way to change one: add the new version and remove
     * the old.
     */
    suspend fun appendToFile(id: String, file: String, pieces: Flow<ByteArray>) { upload(pieces) { core.appendFile(name, id, file) } }
    private suspend fun upload(pieces: Flow<ByteArray>, start: () -> FileWriter): String = inBackground(start).use { writer ->
        try {
            // Waits for the disk, so nothing piles up.
            pieces.collect { inBackground { writer.write(it) } }
        } catch (e: Throwable) {
            withContext(NonCancellable + Dispatchers.IO) { writer.cancel() }
            throw e
        }
        inBackground { writer.finish() }
    }
    suspend fun saveFile(id: String, file: String, to: File) = inBackground { core.saveFile(name, id, file, to.path) }
    suspend fun removeFile(id: String, file: String) = inBackground { core.removeFile(name, id, file) }
}
