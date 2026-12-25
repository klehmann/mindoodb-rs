package de.mindoo.notes

import android.app.Application
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import uniffi.mindoodb_ffi.*

data class Note(val id: String, val title: String, val done: Boolean, val author: String)

sealed interface Screen {
    data object Loading : Screen
    data object Setup : Screen
    data class Waiting(val code: String) : Screen
    data object Notes : Screen
}

/** The notes on screen follow the database: whoever changes it, the query runs again. */
class NoteStore(app: Application) : AndroidViewModel(app) {
    var screen by mutableStateOf<Screen>(Screen.Loading)
        private set
    var notes by mutableStateOf<List<Note>>(emptyList())
        private set
    var status by mutableStateOf("")
        private set
    var syncing by mutableStateOf(false)
        private set
    /** The code to compare, as long as another device of this person has to approve this one. */
    var unapproved by mutableStateOf<String?>(null)
        private set
    /** Other devices of this person that wait here. */
    var devices by mutableStateOf<List<OwnDevice>>(emptyList())
        private set
    var problem by mutableStateOf<String?>(null)
    var search by mutableStateOf("")
        private set
    val hasServer get() = mindoo?.server() != null

    private var mindoo: Mindoo? = null
    private var subscription: Subscription? = null
    private val dir = File(app.filesDir, "mindoodb").path
    private val prefs = app.getSharedPreferences("notes", 0)
    /** The database waits for the disk and the network, so never on the main thread. */
    private val work = Dispatchers.IO.limitedParallelism(1)
    private val password get() = Password.get(getApplication())

    init {
        run({ screen = Screen.Setup }) {
            if (hasTenant(dir)) show(withContext(work) { Mindoo.open(dir, password) })
            else screen = withContext(work) { waitingCode(dir) }?.let(Screen::Waiting) ?: Screen.Setup
        }
    }

    fun create(name: String) = start(name) {
        val tenant = "notes-" + UUID.randomUUID().toString().take(8)
        show(withContext(work) { Mindoo.create(dir, tenant, "cn=$name", password) })
    }
    fun join(link: String, name: String) = start(name) {
        screen = Screen.Waiting(withContext(Dispatchers.IO) { askToJoin(dir, link, "cn=$name", password, Build.MODEL) })
    }
    private fun start(name: String, f: suspend () -> Unit) {
        prefs.edit().putString("author", name).apply()
        screen = Screen.Loading
        run({ screen = Screen.Setup }, f)
    }
    suspend fun enter() {
        try {
            withContext(Dispatchers.IO) { enter(dir, password) }?.let { if (mindoo == null) show(it) }
        } catch (e: MindooException) {
            problem = e.message
        }
    }
    private fun show(m: Mindoo) {
        mindoo = m
        subscription = m.watch(DB, object : ChangeListener {
            override fun changed() = refresh()
        })
        screen = Screen.Notes
        checkDevices()
    }

    fun find(text: String) {
        search = text
        refresh()
    }
    private fun refresh() = with { m ->
        val query = JSONObject(mapOf("sortBy" to JSONArray(listOf("done", "title").map { JSONObject(mapOf("field" to it)) }),
            "fields" to JSONArray(listOf("title", "done", "author"))))
        if (search.isNotEmpty()) query.put("filter", "v.contains(v.field(\"title\"), ${JSONObject.quote(search)})")
        val rows = JSONObject(m.query(DB, query.toString())).getJSONArray("rows")
        val found = List(rows.length()) { i ->
            val row = rows.getJSONObject(i)
            val fields = row.getJSONObject("fields")
            Note(row.getString("docId"), fields.optString("title"), fields.optBoolean("done"), fields.optString("author"))
        }
        withContext(Dispatchers.Main) { notes = found }
    }
    fun add(title: String) = with {
        it.createDoc(DB, JSONObject(mapOf("title" to title, "done" to false, "author" to prefs.getString("author", ""))).toString())
    }
    fun toggle(note: Note) = with { it.updateDoc(DB, note.id, JSONObject(mapOf("done" to !note.done)).toString()) }
    fun delete(note: Note) = with { it.deleteDoc(DB, note.id) }
    private fun checkDevices() = with { m ->
        val code = if (m.isApproved()) null else m.deviceCode()
        val waiting = m.waitingDevices()
        withContext(Dispatchers.Main) {
            unapproved = code
            devices = waiting
            refresh()
        }
    }
    fun decide(device: OwnDevice, approve: Boolean) = with {
        it.decideDevice(device.id, approve)
        withContext(Dispatchers.Main) { checkDevices() }
    }
    fun pause() = with { it.pause() }

    suspend fun sync() {
        val m = mindoo ?: return
        if (syncing) return
        syncing = true
        try {
            val r = withContext(Dispatchers.IO) { m.sync(listOf(DB)) }
            if (r.received + r.sent > 0u) status = "Received ${r.received}, sent ${r.sent}"
            checkDevices()
        } catch (e: MindooException) {
            // Everything goes on without the server.
            status = "Not synced"
            android.util.Log.i("notes", "sync", e)
        } finally {
            syncing = false
        }
    }

    private fun with(f: suspend (Mindoo) -> Unit) {
        val m = mindoo ?: return
        run { withContext(work) { f(m) } }
    }
    private fun run(failed: () -> Unit = {}, f: suspend () -> Unit) {
        viewModelScope.launch {
            try {
                f()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                problem = e.message
                failed()
            }
        }
    }
    override fun onCleared() {
        subscription?.close()
        mindoo?.close()
    }
    private companion object {
        const val DB = "notes"
    }
}
