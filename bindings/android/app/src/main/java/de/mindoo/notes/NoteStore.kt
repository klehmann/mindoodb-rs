package de.mindoo.notes

import android.app.Application
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import de.mindoo.mindoodb.MindooException
import de.mindoo.mindoodb.OwnDevice
import de.mindoo.mindoodb.Doc
import de.mindoo.mindoodb.Tenant
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.add
import kotlinx.serialization.json.addJsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray

@Serializable data class Note(val title: String = "", val done: Boolean = false, val author: String = "")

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
    var notes by mutableStateOf<List<Doc<Note>>>(emptyList())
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
    val hasServer get() = tenant?.server != null

    private var tenant: Tenant? = null
    private var list: Job? = null
    private val dir = File(app.filesDir, "mindoodb")
    private val prefs = app.getSharedPreferences("notes", 0)
    private suspend fun password() = withContext(Dispatchers.IO) { Password.get(getApplication()) }

    init {
        run({ screen = Screen.Setup }) {
            if (Tenant.exists(dir)) show(Tenant.open(dir, password()))
            else screen = Tenant.waitingCode(dir)?.let(Screen::Waiting) ?: Screen.Setup
        }
    }

    fun create(name: String) = start(name) {
        show(Tenant.create(dir, "notes-" + UUID.randomUUID().toString().take(8), "cn=$name", password()))
    }
    fun join(link: String, name: String) = start(name) {
        screen = Screen.Waiting(Tenant.askToJoin(dir, link, "cn=$name", password(), Build.MODEL))
    }
    private fun start(name: String, f: suspend () -> Unit) {
        prefs.edit().putString("author", name).apply()
        screen = Screen.Loading
        run({ screen = Screen.Setup }, f)
    }
    suspend fun enter() {
        try {
            Tenant.enter(dir, password())?.let { if (tenant == null) show(it) }
        } catch (e: MindooException) {
            problem = e.message
        }
    }
    private fun show(t: Tenant) {
        tenant = t
        screen = Screen.Notes
        checkDevices()
        follow()
    }

    fun find(text: String) {
        search = text
        follow()
    }
    private fun follow() {
        val query = buildJsonObject {
            putJsonArray("sortBy") { for (f in listOf("done", "title")) addJsonObject { put("field", f) } }
            putJsonArray("fields") { for (f in listOf("title", "done", "author")) add(f) }
            if (search.isNotEmpty()) put("filter", "v.contains(v.field(\"title\"), ${JsonPrimitive(search)})")
        }
        list?.cancel()
        list = with { it[DB].observe<Note>(query).collect { rows -> notes = rows } }
    }
    fun add(title: String) = with { it[DB].create(Note(title, author = prefs.getString("author", "")!!)) }
    fun toggle(note: Doc<Note>) = with { it[DB].update(note.docId, buildJsonObject { put("done", !note.fields.done) }) }
    fun delete(note: Doc<Note>) = with { it[DB].delete(note.docId) }
    private fun checkDevices() = with {
        unapproved = if (it.isApproved()) null else it.deviceCode
        devices = it.waitingDevices()
    }
    fun decide(device: OwnDevice, approve: Boolean) = with {
        it.decide(device, approve)
        checkDevices()
    }
    fun pause() = with { it.pause() }

    suspend fun sync() {
        val t = tenant ?: return
        if (syncing) return
        syncing = true
        try {
            val r = t.sync(DB)
            if (r.received + r.sent > 0u) status = "Received ${r.received}, sent ${r.sent}"
            // New keys may show notes that were there already.
            if (unapproved != null) follow()
            checkDevices()
        } catch (e: MindooException) {
            // Everything goes on without the server.
            status = "Not synced"
            android.util.Log.i("notes", "sync", e)
        } finally {
            syncing = false
        }
    }

    private fun with(f: suspend (Tenant) -> Unit) = run { tenant?.let { f(it) } }
    private fun run(failed: () -> Unit = {}, f: suspend () -> Unit) = viewModelScope.launch {
        try {
            f()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            problem = e.message
            failed()
        }
    }
    override fun onCleared() {
        tenant?.close()
    }
    private companion object {
        const val DB = "notes"
    }
}
