package de.mindoo.mindoodb

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.serialization.Serializable
import uniffi.mindoodb_ffi.ViewWalk

/** What is open or selected: all rows, or none, but for these exceptions. */
@Serializable data class RowMarks(val all: Boolean = false, val others: Set<EntryId> = emptySet()) {
    fun has(entry: EntryId): Boolean = all != entry in others
}
/** How many documents are different after an update. */
@Serializable data class ViewUpdate(val added: Int, val removed: Int)

private suspend inline fun <reified T> ViewWalk.answer(op: String, vararg what: Pair<String, Any?>): T =
    inBackground { json.decodeFromString<T>(ask(fieldsOf("op" to op, *what).toString())) }
private suspend fun ViewWalk.row(op: String, vararg what: Pair<String, Any?>): ViewRow? = answer(op, *what)
private suspend fun ViewWalk.tell(op: String, vararg what: Pair<String, Any?>) {
    inBackground { ask(fieldsOf("op" to op, *what).toString()) }
}
private fun of(entry: EntryId) = mapOf("origin" to entry.origin, "id" to entry.id)
private fun of(entries: Iterable<EntryId>) = entries.map(::of)
private fun below(row: ViewRow?) = row?.let { mapOf("origin" to it.origin, "path" to it.path) }

/**
 * Goes through a view step by step, up and down, and remembers where it is, which categories are open and
 * what is selected. Make one with [Database.navigate].
 *
 * Steps go to rows that are open, as somebody sees them on the screen. They return the row it is at then, or null if
 * there is none: in that case it stays where it was.
 */
class ViewNavigator internal constructor(private val core: ViewWalk) : AutoCloseable {
    enum class Only(internal val word: String) { CATEGORIES("categories"), DOCUMENTS("documents") }

    /**
     * Brings the rows up to date. Until then everything stays as it was, unless somebody else looks at the same view.
     * It stays at its row, also if others came before it.
     */
    suspend fun update(): ViewUpdate = core.answer("update")
    override fun close() = core.close()

    // ---- steps

    /** The row it is at. Null at the beginning, before the first step. */
    suspend fun current(): ViewRow? = core.row("current")
    suspend fun first(): ViewRow? = core.row("first")
    suspend fun last(): ViewRow? = core.row("last")
    suspend fun next(): ViewRow? = core.row("next")
    suspend fun previous(): ViewRow? = core.row("prev")
    /** On the same level, also if the category is open. */
    suspend fun nextSibling(): ViewRow? = core.row("nextSibling")
    suspend fun previousSibling(): ViewRow? = core.row("prevSibling")
    suspend fun parent(): ViewRow? = core.row("parent")
    /** Also if the category is closed. */
    suspend fun firstChild(): ViewRow? = core.row("firstChild")
    suspend fun lastChild(): ViewRow? = core.row("lastChild")
    suspend fun nextSelected(): ViewRow? = core.row("nextSelected")
    suspend fun previousSelected(): ViewRow? = core.row("prevSelected")
    /** To a [ViewRow.place] such as `2.1.4`, also below closed categories. */
    suspend fun goTo(place: String): ViewRow? = core.row("goTo", "place" to place)

    // ---- rows, without going there

    suspend fun rowAt(place: String): ViewRow? = core.row("at", "place" to place)
    /** By the values on the way to it, such as `category("Spain", "Madrid")`, or `category(2026, 1)`. */
    suspend fun category(vararg path: Any?): ViewRow? = core.row("findCategory", "path" to path.toList())
    /** What all rows together are: its [ViewRow.totals] and [ViewRow.descendants] are those of the view. */
    suspend fun root(): ViewRow = core.answer("root")
    /** What is directly below a category, or at the top, whether it is open or not. All at once: for very many use [read]. */
    suspend fun children(of: ViewRow? = null): List<ViewRow> = core.answer("children", "of" to below(of))
    /**
     * Those of the categories directly below [of], or at the top, that have the value [key], one [from] .. [to], where
     * null is an open end, or a text that [startsWith] this.
     */
    suspend fun categories(of: ViewRow? = null, key: Any? = null, from: Any? = null, to: Any? = null, startsWith: String? = null) =
        children(of, true, key, from, to, startsWith)
    /** The same for documents, by the first sorted column. */
    suspend fun documents(of: ViewRow? = null, key: Any? = null, from: Any? = null, to: Any? = null, startsWith: String? = null) =
        children(of, false, key, from, to, startsWith)
    private suspend fun children(of: ViewRow?, categories: Boolean, key: Any?, from: Any?, to: Any?, startsWith: String?): List<ViewRow> =
        if (startsWith != null) core.answer("childrenStarting", "of" to below(of), "categories" to categories, "text" to startsWith)
        else core.answer("childrenBetween", "of" to below(of), "categories" to categories, "from" to (key ?: from), "to" to (key ?: to))
    /** Everywhere a document is in the view. */
    suspend fun rowsOf(document: EntryId): List<ViewRow> = core.answer("places", "document" to of(document))

    // ---- many rows

    /** Goes on by so many rows, 1,000 at most, and returns them. Fewer: that was the end. */
    suspend fun read(count: Int, backwards: Boolean = false, selectedOnly: Boolean = false, withCurrent: Boolean = false): List<ViewRow> =
        core.answer("read", "count" to count.coerceAtLeast(0), "backwards" to backwards, "selectedOnly" to selectedOnly, "withCurrent" to withCurrent)
    /** All open rows from the first one down, or from the last one up. It moves along, a page ahead. */
    fun rows(backwards: Boolean = false, selectedOnly: Boolean = false): Flow<ViewRow> = flow {
        var here = (if (backwards) last() else first()) != null
        var withCurrent = true
        while (here) {
            val page = read(200, backwards, selectedOnly, withCurrent)
            page.forEach { emit(it) }
            here = page.size == 200
            withCurrent = false
        }
    }

    // ---- ids

    /** These documents in the order of the view, each once. Those that are not in it are left out. */
    suspend fun sorted(documents: Iterable<EntryId>): List<EntryId> = core.answer("sorted", "documents" to of(documents))
    /** Of all documents that the view has from there. */
    suspend fun documentIds(origin: String): List<String> = core.answer("docIds", "origin" to origin)
    suspend fun origins(): List<String> = core.answer("origins")

    // ---- open categories

    suspend fun expand(vararg entries: EntryId) = core.tell("expand", "entries" to of(entries.asIterable()), "on" to true)
    suspend fun collapse(vararg entries: EntryId) = core.tell("expand", "entries" to of(entries.asIterable()), "on" to false)
    suspend fun expandAll() = core.tell("expandAll", "on" to true)
    suspend fun collapseAll() = core.tell("expandAll", "on" to false)
    /** So many levels are open, whatever else is closed. 0 is none. */
    suspend fun expandLevels(levels: Int) = core.tell("expandToLevel", "level" to levels.coerceAtLeast(0))
    suspend fun expansion(): RowMarks = core.answer("expansion")
    suspend fun setExpansion(marks: RowMarks) = core.tell("setExpansion", "marks" to json.encodeToJsonElement(RowMarks.serializer(), marks))

    // ---- selected rows

    /** [withCategories] also selects those the documents are in. */
    suspend fun select(vararg entries: EntryId, withCategories: Boolean = false) =
        core.tell("select", "entries" to of(entries.asIterable()), "on" to true, "withCategories" to withCategories)
    suspend fun deselect(vararg entries: EntryId) = core.tell("select", "entries" to of(entries.asIterable()), "on" to false)
    suspend fun selectAll() = core.tell("selectAll", "on" to true)
    suspend fun deselectAll() = core.tell("selectAll", "on" to false)
    suspend fun selection(): RowMarks = core.answer("selection")
    suspend fun setSelection(marks: RowMarks) = core.tell("setSelection", "marks" to json.encodeToJsonElement(RowMarks.serializer(), marks))
}

/**
 * The documents of several categories of a view as one sorted list. A document that is in more than one comes once.
 * Make one with [Database.merge].
 */
class MergedList internal constructor(private val core: ViewWalk) : AutoCloseable {
    suspend fun update(): ViewUpdate = core.answer("update")
    override fun close() = core.close()
    suspend fun current(): ViewRow? = core.row("current")
    suspend fun first(): ViewRow? = core.row("first")
    suspend fun last(): ViewRow? = core.row("last")
    suspend fun next(): ViewRow? = core.row("next")
    suspend fun previous(): ViewRow? = core.row("prev")
    /** To a place of the view, if it is in one of the categories. */
    suspend fun goTo(place: String): ViewRow? = core.row("goTo", "place" to place)
    /** To the [ViewRow.cursor] of a row, or the next one if that is gone. */
    suspend fun goToCursor(cursor: String): ViewRow? = core.row("goToCursor", "cursor" to cursor)
    suspend fun rowAt(place: String): ViewRow? = core.row("at", "place" to place)
    /** A page, wherever the list is. [after] is [ViewRows.next] of the one before. */
    suspend fun page(after: String? = null, count: Int = 50, backwards: Boolean = false): ViewRows =
        core.answer("page", "after" to after, "count" to count.coerceAtLeast(0), "backwards" to backwards)
    /** The categories that are there. */
    suspend fun categories(): List<ViewRow> = core.answer("roots")
    /** Has to go through the list. [atMost] is quick, but counts documents that are in several categories several times. */
    suspend fun count(atMost: Boolean = false): Int = core.answer("count", "atMost" to atMost)
}
