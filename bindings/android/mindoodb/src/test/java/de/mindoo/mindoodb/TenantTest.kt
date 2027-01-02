package de.mindoo.mindoodb

import java.io.File
import java.nio.file.Files
import java.time.Instant
import java.util.UUID
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Test

@Serializable data class Person(val name: String, val country: String, val age: Int)

@Serializable enum class State { PLANNED, SEEN }
object StateSerializer : AtomicAs<State>(State.serializer())
@Serializable data class Film(
    val title: String,
    @Serializable(StateSerializer::class) val state: State = State.PLANNED,
    val code: Atomic? = null,
    val likes: Counter = 0,
    val released: Timestamp,
    val cover: Bytes? = null,
)

class TenantTest {
    private fun obj(s: String) = Json.decodeFromString<JsonObject>(s)
    private suspend fun fails(f: suspend () -> Unit) {
        try { f() } catch (_: MindooException) { return }
        fail("nothing went wrong")
    }

    @Test fun everythingOnOneDevice() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")
            assertTrue(Tenant.exists(File(dir, "t")) && team.id.length == 24 && team.isAdmin && team.server == null)
            assertEquals("Our team", team.label())
            fails { Tenant.create(File(dir, "x"), "x", "cn=anna", "secret") }
            val people = team["people"]
            val ada = people.create(Person("Ada", "Spain", 36))
            people.create(Person("Ben", "Spain", 40))
            people.create(Person("Cleo", "France", 39))
            assertEquals(Person("Ada", "Spain", 36), people.document<Person>(ada))
            assertNull(people.document<Person>("nobody"))
            val byName = obj("""{ "sortBy": [{ "field": "name" }], "fields": ["name", "country", "age"] }""")
            assertEquals(listOf("Ada", "Ben", "Cleo"), people.query<Person>(byName).map { it.fields.name })
            fails { people.query<Person>(obj("""{ "filter": { "no": "expression" } }""")) }

            // A list on the screen.
            val seen = launch { withTimeout(10_000) { people.observe<Person>(byName).first { it.last().fields.name == "Zoe" } } }
            people.update(ada, obj("""{ "name": "Zoe" }"""))
            seen.join()
            assertTrue(!seen.isCancelled)

            val design = obj("""{ "columns": [{ "name": "country", "isCategory": true, "sorting": "ascending" },
                { "name": "name", "sorting": "ascending" }, { "name": "age", "totalMode": "sum" }] }""")
            assertEquals(0, people.view(design, ViewPage(asIs = true)).rows.size)
            val steps = people.viewUpdates(design).toList()
            assertEquals(ViewProgress(ViewProgress.Phase.VIEW, steps.last().source, 3, 3, true), steps.last())
            assertEquals(1, steps.count { it.done })
            assertEquals(2, people.view(design, ViewPage(asIs = true)).rows.size)
            val closed = people.view(design)
            assertEquals(listOf("France", "Spain"), closed.rows.map { it.value!!.jsonPrimitive.content })
            assertEquals(76.0, closed.rows[1].totals["age"]!!, 0.0)
            val open = people.view(design, ViewPage(toggled = setOf(closed.rows[1].entry)))
            assertEquals(listOf("1", "2", "2.1", "2.2"), open.rows.map { it.place })
            assertTrue(open.rows[1].isOpen && open.next == null)

            suspend fun rows(page: ViewPage) = people.view(design, page).rows.map { (it.value ?: it.values["name"])!!.jsonPrimitive.content }
            assertEquals(listOf("France", "Cleo"), rows(ViewPage(openLevels = 1, count = 2)))
            assertEquals(listOf("Spain"), rows(ViewPage(key = JsonPrimitive("spain"))))
            assertEquals(listOf("Ben"), rows(ViewPage(category = "Spain", startsWith = "b")))
            assertEquals(listOf("Spain"), rows(ViewPage(from = JsonPrimitive("G"), to = JsonPrimitive("T"))))
            assertEquals(listOf("Spain", "Zoe"), rows(ViewPage(ids = listOf(ada), allOpen = true)))

            // Step by step.
            fun label(r: ViewRow?) = r?.let { (it.value ?: it.values["name"])!!.jsonPrimitive.content }
            people.navigate(design).use { nav ->
                assertEquals(listOf("France", "Spain", null, "Spain"), listOf(nav.next(), nav.next(), nav.next(), nav.current()).map(::label))
                val steps = listOf(nav.lastChild(), nav.previousSibling(), nav.parent(), nav.previousSibling())
                assertEquals(listOf("Zoe", "Ben", "Spain", "France"), steps.map(::label))
                nav.expandAll()
                assertEquals(listOf("Zoe", "Ben", "Spain", "Cleo", "France"), nav.rows(backwards = true).toList().map(::label))
                val spain = nav.category("Spain")!!
                assertEquals(listOf("Ben", "Zoe"), nav.children(spain).map(::label))
                assertEquals(listOf("Spain"), nav.categories(from = "G").map(::label))
                val ben = nav.documents(spain, startsWith = "b").single()
                assertEquals(Triple(listOf(JsonPrimitive("Spain")), 2, false), Triple(ben.path, ben.siblings, ben.isSelected))
                nav.select(ben.entry, withCategories = true)
                assertEquals(RowMarks(others = setOf(ben.entry, spain.entry)), nav.selection())
                assertEquals(listOf("Spain", "Ben"), nav.rows(selectedOnly = true).toList().map(::label))
                nav.setExpansion(nav.expansion())
                assertEquals("Ben", label(nav.goTo(ben.place)))
                val abe = people.create(Person("Abe", "Spain", 5))
                assertEquals(ViewUpdate(1, 0), nav.update())
                assertEquals("2.2", nav.current()!!.place)
                assertEquals(4, nav.documentIds("people").size)
                assertEquals(listOf(abe, ben.id), nav.sorted(listOf(ben.entry, EntryId("people", abe))).map { it.id })
                assertEquals(listOf("2.2"), nav.rowsOf(ben.entry).map { it.place })
                assertEquals(120.0, nav.root().totals["age"]!!, 0.0)
                people.merge(design, listOf(listOf("Spain"), listOf("France"))).use { list ->
                    val top = list.page(count = 3)
                    assertEquals(listOf("Abe", "Ben", "Cleo"), top.rows.map(::label))
                    assertEquals(listOf("Zoe"), list.page(after = top.next).rows.map(::label))
                    assertEquals(4, list.count())
                    assertEquals("Ben", label(list.goToCursor(top.rows[1].cursor!!)))
                }
                people.delete(abe)
            }

            team["guests"].create(Person("Gil", "Spain", 1))
            val both = JsonObject(design + obj("""{ "sources": [{ "db": "people" }, { "db": "guests" }] }"""))
            assertEquals(listOf("people", "guests", "people"), people.view(both, ViewPage(category = "Spain")).rows.map { it.origin })

            // Also from another tenant.
            Tenant.create(File(dir, "south"), "South", "anna/south", "secret").use { south ->
                south["people"].create(Person("Sam", "Spain", 4))
                val across = JsonObject(design + obj("""{ "sources": [{ "db": "people" },
                    { "db": "people", "tenant": "${south.id}", "origin": "south" }] }"""))
                val sum = people.view(across, ViewPage(key = JsonPrimitive("Spain"), allOpen = true)).rows
                assertEquals(80.0, sum[0].totals["age"]!!, 0.0)
                assertEquals(listOf("people", "south", "people"), sum.drop(1).map { it.origin })
            }

            // The same for a view.
            val page = launch { withTimeout(10_000) { people.observeView(design).first { it.rows.size == 3 } } }
            val dora = people.create(Person("Dora", "Peru", 1))
            page.join()
            assertTrue(!page.isCancelled)
            people.delete(dora)

            people.enableSearch("name")
            assertEquals(listOf(ada), people.search("zo").map { it.id })
            val changes = people.history(ada).changes
            val first = changes[changes.size - 2]
            assertEquals("cn=anna/o=team", first.by)
            assertEquals("Ada", people.documentAfter<Person>(ada, first)!!.name)
            people.restore(ada, first)
            assertEquals("Ada", people.document<Person>(ada)!!.name)

            val file = people.addFile(ada, "hello".toByteArray(), "text/plain", "a.txt")
            assertEquals(listOf("a.txt"), people.files(ada).map { it.fileName })
            assertArrayEquals("el".toByteArray(), people.readFileRange(ada, file, 1, 3))
            people.saveFile(ada, file, File(dir, "copy"))
            assertEquals("hello", File(dir, "copy").readText())
            team.pause()
            team.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun anotherPassword() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "old")
            val id = team["notes"].create(fieldsOf("title" to "Milk"))
            fails { team.changePassword("wrong", "new") }
            team.changePassword("old", "new")
            team.close()
            fails { Tenant.open(File(dir, "t"), "old") }
            Tenant.open(File(dir, "t"), "new").use { assertEquals("Milk", it["notes"].document<JsonObject>(id)?.get("title")?.jsonPrimitive?.content) }
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun wrongPassword() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret", Storage.FILES).close()
            fails { Tenant.open(File(dir, "t"), "wrong") }
            Tenant.open(File(dir, "t"), "secret").close()
            fails { Tenant.askToJoin(File(dir, "u"), "nonsense", "x", "y", "z") }
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun kindsOfErrors() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")
            suspend fun kind(work: suspend () -> Unit): ErrorKind? = try { work(); null } catch (e: Exception) { ErrorKind.of(e) }
            assertEquals(ErrorKind.WrongPassword, kind { Tenant.open(File(dir, "t"), "wrong") })
            assertEquals(ErrorKind.NoServer, kind { team.sync() })
            assertEquals(ErrorKind.Network, kind { team.publish("http://127.0.0.1:9") })
            assertEquals(ErrorKind.Invalid, kind { team["notes"].query<JsonObject>(obj("""{"filter":{"no":"expression"}}""")) })
            assertEquals(ErrorKind.Other, kind { throw IllegalStateException() })
            assertEquals(ErrorKind.Bug, kind { throw uniffi.mindoodb_ffi.InternalException("") })
            fun failed(kind: String) = uniffi.mindoodb_ffi.MindooException.Failed("slow down", kind, 1.5, null, false)
            val e: MindooException = failed("rateLimited")
            assertEquals(listOf(ErrorKind.RateLimited, 1500L, "slow down"), listOf(e.kind, e.retryAfter?.inWholeMilliseconds, e.message))
            assertEquals(ErrorKind.Other, failed("later").kind)
            team.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun filesInPieces() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val films = Tenant.create(File(dir, "t"), "Films", "Anna Smith/Acme", "secret")["films"]
            val film = films.create(obj("""{ "title": "Sea" }"""))
            val all = ByteArray(900_000) { (it * 7 / 5).toByte() }
            val id = films.addFileStream(film, piecesOf { all.copyOf(700_000).inputStream() }, "video/mp4", "sea.mp4")
            films.appendToFile(film, id, piecesOf { all.copyOfRange(700_000, all.size).inputStream() })
            val broken = flow {
                emitAll(piecesOf { all.inputStream() })
                error("no camera")
            }
            try { films.addFileStream(film, broken, "video/mp4", "half.mp4"); fail("nothing went wrong") } catch (_: IllegalStateException) {}
            assertEquals(listOf("sea.mp4"), films.files(film).map { it.fileName })

            films.openFile(film, id).use { file ->
                assertEquals(900_000L, file.size)
                assertArrayEquals(all.copyOfRange(262_100, 262_200), file.read(262_100, 100))
                assertEquals(listOf(10, 0), listOf(file.read(899_990, 100).size, file.read(900_000, 1).size))
                assertArrayEquals(all.copyOfRange(100_000, all.size), file.pieces(100_000).toList().fold(ByteArray(0), ByteArray::plus))
            }
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun kindsOfValues() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Films", "Anna Smith/Acme", "secret")
            val films = team["films"]
            val day = Instant.ofEpochMilli(1_800_000_000_123)
            val id = films.create(Film("Sea", likes = 2, released = day, cover = byteArrayOf(1, -1)))
            val film = films.document<Film>(id)!!
            assertEquals(listOf(State.PLANNED, null, 2L, day), listOf(film.state, film.code, film.likes, film.released))
            assertTrue(film.cover.contentEquals(byteArrayOf(1, -1)))
            val bare = films.create(fieldsOf("title" to "Sky", "released" to day, "state" to State.SEEN, "code" to atomic("x")))
            films.update(bare, fieldsOf("likes" to counter(4)))
            assertEquals(Film("Sky", State.SEEN, "x", 4, day), films.document<Film>(bare))

            val both = (field("likes") gt 1) and (field("released") eq day)
            assertEquals(listOf("Sky", "Sea"), films.query<Film>(both, listOf(Sort.descending("likes")), limit = 5).map { it.fields.title })
            assertEquals(listOf("Sky"), films.query<Film>(both and !(field("title") contains "SE")).map { it.fields.title })
            assertEquals(listOf(id), films.query<Film>(field("state") isOneOf listOf(State.PLANNED)).map { it.id })
            val seen = films.text(id, "title")!!
            films.edit(id) {
                set(at("cast", "lead"), "Eva")
                set("released", Instant.EPOCH)
                add("likes", 3)
                append("tags", "blue", "green")
                insert("tags", 0, "red")
                removeItems("tags", 1)
                write("title", "The Sea")
                writeSpans("review", listOf(Span.text("A "), Span.text("great", "bold" to true), Span.text(" film")))
                remove("cover")
            }
            films.edit(id, since = seen) { write("title", "Sea and Sky") }
            films.edit(id) { replaceText("review", 0, 1, "One"); format("review", 0, 3, "em" to true) }
            val now = films.document<JsonObject>(id)!!
            assertEquals(obj("""{ "title": "The Sea and Sky", "likes": 5, "tags": ["red", "green"], "cast": { "lead": "Eva" },
                "released": "1970-01-01T00:00:00.000Z", "review": "One great film" }"""), JsonObject(now.filterKeys { it[0] != '_' } - "state" - "code"))
            val review = films.text(id, "review")!!
            assertEquals(listOf(Span.text("One", "em" to true), Span.text(" "), Span.text("great", "bold" to true), Span.text(" film")), review.spans)
            assertEquals(null, films.text("nobody", "title"))
            team.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun databasesOnThisDevice() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        val team = Tenant.create(dir, "Our team", "anna/team", "secret")
        suspend fun here() = team.databases().map { it.name to it.unsent.toInt() }
        for (db in listOf("notes", "films")) team[db].create(fieldsOf("title" to db))
        assertEquals(listOf("films" to 1, "notes" to 1), here())
        assertTrue(runCatching { team.deleteDatabase("notes") }.isFailure)
        team.deleteDatabase("notes", unsentToo = true)
        assertEquals(listOf("films" to 1), here())
        assertTrue(runCatching { team.deleteFromDevice() }.isFailure)
        team.deleteFromDevice(anyway = true)
        assertTrue(!Tenant.exists(dir))
    }

    /** At a server that runs already: see interop/joining.sh. */
    @Test fun allWaysIntoATenant() = runBlocking {
        val url = System.getenv("MINDOODB_SERVER_URL")
        assumeTrue(url != null)
        val dir = Files.createTempDirectory("mindoodb").toFile()
        suspend fun enter(name: String, server: String? = null): Tenant = withTimeout(90_000) {
            var team = Tenant.enter(File(dir, name), "secret", server)
            while (team == null) { delay(3000); team = Tenant.enter(File(dir, name), "secret", server) }
            team
        }
        suspend fun ask(at: String, name: String, device: String) = Tenant.requestToJoin(File(dir, at), name, "secret", device)
        suspend fun titles(team: Tenant): List<String?> {
            assertEquals(0u, team.sync("notes").refused)
            return team["notes"].query<JsonObject>(sortBy = listOf(Sort.ascending("title"))).map { it.fields["title"]?.jsonPrimitive?.content }
        }
        suspend fun add(team: Tenant, title: String) {
            team["notes"].create(obj("""{ "title": "$title" }"""))
            assertEquals(0u, team.sync("notes").refused)
        }
        try {
            val anna = Tenant.create(File(dir, "anna"), "Our team", "Anna Smith/Acme", "secret")
            anna.publish(url!!, File(System.getenv("MINDOODB_SERVER_USER")!!).readText(), System.getenv("MINDOODB_SERVER_PASSWORD")!!)
            add(anna, "A")

            // A device of her own, without an administrator.
            val request = ask("tablet", "Anna Smith/Acme", "Tablet")
            assertEquals(request, Tenant.waitingRequest(File(dir, "tablet")))
            val seen = anna.readRequest(request)
            assertEquals(Triple("Tablet", true, Tenant.waitingCode(File(dir, "tablet"))), Triple(seen.device, seen.isOwnName, seen.code))
            assertTrue(anna.canAddDevices())
            anna.addOwnDevice(request)
            val tablet = enter("tablet", url)
            assertTrue(tablet.isApproved() && !tablet.isAdmin)
            assertEquals(listOf("A"), titles(tablet))
            add(tablet, "B")
            assertEquals(listOf("Tablet" to tablet.deviceCode), anna.ownDevices().map { it.label to it.code })

            // Somebody else: the administrator lets them in, and they add a device themselves.
            val from = ask("ben", "Ben Miller/Acme", "Phone")
            fails { anna.addOwnDevice(from) }
            anna.decideRequest(anna.readRequest(from), accept = true)
            val ben = enter("ben", url)
            assertEquals(listOf("A", "B"), titles(ben))
            ben.addOwnDevice(ask("ben-2", "Ben Miller/Acme", "Tablet"))
            val second = enter("ben-2", url)
            assertEquals(listOf("A", "B"), titles(second))
            val key = ben.fetchKey()
            add(second, "C")

            // Without the password.
            val some = Tenant.fetchInBackground(File(dir, "ben"), key, atMost = 20.seconds)
            assertTrue(some.complete && some.databases.single().let { it.name == "notes" && it.changes > 0u })
            assertEquals(emptyList<FetchedDatabase>(), Tenant.fetchInBackground(File(dir, "ben"), ben.fetchKey(key)).databases)
            fails { Tenant.fetchInBackground(File(dir, "ben"), "{}") }
            ben.stopFetching()

            // With a link for one person.
            val link = anna.invite(person = "Cleo Jones/Acme")
            Tenant.askToJoin(File(dir, "cleo"), link, "Cleo Jones/Acme", "secret", "Phone")
            val waiting = anna.joinRequests().single()
            assertEquals(Triple("cn=Cleo Jones/o=Acme", true, emptyList<String>()), Triple(waiting.name, waiting.isProven, waiting.problems))
            anna.decideRequest(waiting, accept = true)
            val cleo = enter("cleo")
            add(cleo, "D")
            for (team in listOf(cleo, ben, anna, tablet)) assertEquals(listOf("A", "B", "C", "D"), titles(team))

            // What nobody keeps. Whoever does not listen yet hears nothing, so it is said until somebody does.
            val live = anna["notes"].live()
            val saying = launch { while (true) { live.send("typing", mapOf("room" to "lobby")); delay(300) } }
            val typing = ben["notes"].live().messages.first()
            saying.cancelAndJoin()
            assertEquals(Triple("cn=Anna Smith/o=Acme", "typing", mapOf("room" to "lobby")), Triple(typing.from, typing.kind, typing.dataAs<Map<String, String>>()))
            assertTrue(kotlin.math.abs(typing.date.toEpochMilli() - System.currentTimeMillis()) < 60_000)
            val done = launch { while (true) { live.send("done"); delay(300) } }
            assertEquals(JsonNull, ben["notes"].live().messages.first { it.kind == "done" }.data)
            done.cancelAndJoin()
            assertTrue(runCatching { live.send("") }.isFailure)

            // The administrator's key in parts.
            assertEquals(AdminAccess.WHOLE, anna.adminKey.state().access)
            val own = anna.administration.members().single { it.isMe }.devices
            val phone = own.single { it.isThis }
            assertEquals(phone.id to null, own.single { !it.isThis }.addedBy to phone.addedBy)
            assertTrue(runCatching { anna.adminKey.share(emptyList()) }.isFailure)
            val sheet = anna.adminKey.share(own)
            assertTrue(sheet.devices.size == 2 && "Tablet" in sheet.devices)
            anna.adminKey.lock()
            assertTrue(anna.adminKey.state().access == AdminAccess.LOCKED && anna.isAdmin)
            tablet.sync()
            tablet.adminKey.ask("Let Dora in")
            anna.sync()
            val asked = anna.adminKey.requests().single()
            assertEquals("Tablet" to "Let Dora in", asked.device to asked.reason)
            anna.adminKey.answer(asked, allow = true)
            tablet.sync()
            val open = tablet.adminKey.state()
            assertEquals(AdminAccess.OPEN to sheet.devices, open.access to open.devices)
            assertTrue(open.openUntil!!.toEpochMilli() > System.currentTimeMillis())
            tablet.adminKey.lock()
            assertEquals(AdminAccess.ASKED, tablet.adminKey.askAndWait("Nobody looks", 200.milliseconds).access)
            val answer = async { tablet.adminKey.askAndWait("Once more") }
            while (true) {
                anna.sync()
                val request = anna.adminKey.requests().find { it.reason == "Once more" } ?: continue
                anna.adminKey.answer(request, allow = false)
                break
            }
            assertEquals(AdminAccess.REFUSED, answer.await().access)
            anna.adminKey.open(sheet.code)
            assertEquals(AdminAccess.OPEN, anna.adminKey.state().access)
            // All devices are lost, and two people help.
            assertEquals(null, anna.recovery.contacts())
            anna.recovery.setContacts(listOf("Ben Miller/Acme", "Cleo Jones/Acme"))
            val protection = anna.recovery.protection()
            assertEquals(listOf(true, false, true), listOf(protection.hasContacts, protection.hasSheet, protection.isProtected))
            for (team in listOf(ben, cleo)) team.sync()
            assertEquals(listOf("cn=Anna Smith/o=Acme"), ben.recovery.peopleToHelp())
            val help = listOf(ben, cleo).map { it.recovery.help("Anna Smith/Acme") }
            val back = Tenant.recover(File(dir, "back"), "secret", "New phone", help) ?: enter("back")
            assertEquals(listOf("A", "B", "C", "D"), titles(back))
            val contacts = back.recovery.contacts()!!
            assertTrue(contacts.names.size == 2 && contacts.isActive && contacts.date.toEpochMilli() > System.currentTimeMillis() - 600_000)
            back.recovery.removeContacts()
            assertEquals(null, back.recovery.contacts())
            // All devices are lost again, and there is a sheet of paper.
            val printed = Help(back.recovery.createSheet("my first school"), "my first school")
            assertTrue(back.recovery.protection().hasSheet)
            val paper = Tenant.recover(File(dir, "paper"), "secret", "By paper", listOf(printed)) ?: enter("paper")
            assertEquals(listOf("A", "B", "C", "D"), titles(paper))
            paper.recovery.removeSheets()
            assertTrue(!paper.recovery.protection().hasSheet)
            paper.close()
            back.close()

            // Groups and rights.
            val administration = anna.administration
            administration.addToGroup("Editors", listOf("Ben Miller/Acme"))
            assertEquals(listOf(MemberGroup("editors", listOf("cn=Ben Miller/o=Acme"))), administration.groups())
            assertEquals(null, administration.access())
            val limits = Access(change = false, delete = false, undelete = false)
            administration.setAccess(limits)
            assertEquals(limits, administration.access("notes"))
            val conditions = listOf(obj("""{ "key": "title", "op": "equals", "value": "A" }"""))
            val rule = AccessRule(AccessOperation.CHANGE, "notes", groups = listOf("Editors"), conditions = conditions)
            val stored = rule.copy(id = administration.setRule(rule))
            assertEquals(listOf(stored), administration.rules())
            assertEquals(stored.id, administration.setRule(stored))
            fails { cleo.administration.deleteRule(stored.id) }
            for (team in listOf(anna, ben, cleo)) team.sync("notes")
            val first = anna["notes"].query<JsonObject>(sortBy = listOf(Sort.ascending("title"))).first().id
            suspend fun may(team: Tenant) = team["notes"].can(AccessOperation.CHANGE, first, obj("""{ "title": "A" }"""))
            assertEquals(Triple(true, false, true), Triple(may(ben), may(cleo), cleo["notes"].can(AccessOperation.CREATE)))
            fails { cleo["notes"].update(first, obj("""{ "title": "Z" }""")) }
            administration.clearAccess()
            // Somebody leaves.
            administration.removeMember("Cleo Jones/Acme", wipe = true)
            val left = administration.members().single { it.name == "cn=Cleo Jones/o=Acme" }
            assertEquals(listOf(false, true, true), listOf(left.isMe, left.devices.single().isRemoved, left.devices.single().shallWipe))
            anna.sync()
            fails { cleo.sync() }

            // A device is taken back.
            ben.removeOwnDevice(ben.ownDevices().single())
            ben.sync()
            assertTrue(ben.ownDevices().isEmpty())
            fails { second.sync("notes") }
            for (team in listOf(anna, tablet, ben, second, cleo)) team.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun moreForAdministrators() = runBlocking {
        val url = System.getenv("MINDOODB_SERVER_URL")
        assumeTrue(url != null)
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val anna = Tenant.create(File(dir, "anna"), "Our team", "Anna Smith/Acme", "secret")
            anna.publish(url!!, File(System.getenv("MINDOODB_SERVER_USER")!!).readText(), System.getenv("MINDOODB_SERVER_PASSWORD")!!)
            suspend fun join(at: String, name: String): Tenant {
                anna.decideRequest(anna.readRequest(Tenant.requestToJoin(File(dir, at), name, "secret", "Laptop")), accept = true)
                anna.sync()
                return withTimeout(90_000) {
                    var team = Tenant.enter(File(dir, at), "secret", url)
                    while (team == null) { delay(3000); team = Tenant.enter(File(dir, at), "secret", url) }
                    team
                }
            }
            val ben = join("ben", "Ben Miller/Acme")
            val cleo = join("cleo", "Cleo Jones/Acme")
            suspend fun sync(vararg databases: String) { for (team in listOf(anna, ben, cleo, anna)) team.sync(*databases) }
            val administration = anna.administration

            // Another administrator.
            val request = ben.administration.requestToBeAdmin("Laptop", "secret")
            val asked = administration.readAdminRequest(request)
            assertEquals(Triple("cn=Ben Miller/o=Acme", "Laptop", false), Triple(asked.name, asked.label, asked.code.isEmpty()))
            administration.addAdmin(request)
            sync()
            assertEquals(Triple(false, true, true), Triple(ben.adminKey.state().isFounder, anna.adminKey.state().isFounder, ben.isAdmin))
            ben.administration.addToGroup("Sales", listOf("Cleo Jones/Acme"))
            val admin = administration.admins().single()
            assertEquals(Triple("cn=Ben Miller/o=Acme", AdminStatus.ACTIVE, null), Triple(admin.name, admin.status, admin.until))
            assertTrue(admin.from > Instant.EPOCH.plusSeconds(1_000_000_000))
            administration.endAdmin(admin)
            assertEquals(AdminStatus.ENDED, administration.admins().single().status)
            administration.resumeAdmin(admin)

            // A key for some.
            val keys = anna.keys
            keys.create("board", "The board", people = listOf("Ben Miller/Acme"))
            val secret = anna["notes"].create(fieldsOf("title" to "Secret"), key = "board")
            anna["notes"].create(fieldsOf("title" to "Open"))
            sync("notes")
            suspend fun count(team: Tenant) = team["notes"].query<JsonObject>().size
            assertEquals(2 to 1, count(ben) to count(cleo))
            val key = keys.all().single()
            assertEquals(listOf("board", "The board", null, 2, true), listOf(key.id, key.title, key.comment, key.people.size, key.isHere))
            keys.share("board", listOf("Cleo Jones/Acme"))
            keys.unshare("board", listOf("Ben Miller/Acme"))
            sync("notes")
            assertEquals(2, count(cleo))
            administration.setAccess(Access())
            keys.setForDatabase("minutes", "board")
            assertEquals("board", keys.ofDatabase("minutes"))
            keys.setForDatabase("minutes", null)
            keys.delete("board")
            assertEquals(listOf(false), keys.all().map { it.isShared })

            // One that somebody made without an administrator, in a file.
            val chat = cleo["chat"]
            cleo.keys.createLocal("diary")
            chat.create(fieldsOf("text" to "Dear diary"), key = "diary")
            cleo.keys.renew("diary")
            val saved = cleo.keys.exportKeys(listOf("diary"), "pass")
            val wrong = try { ben.keys.importKeys(saved, "wrong"); null } catch (e: Exception) { ErrorKind.of(e) }
            assertEquals(ErrorKind.WrongPassword, wrong)
            assertEquals(listOf("diary"), ben.keys.importKeys(saved, "pass"))
            suspend fun talk(team: Tenant) = team["chat"].query<JsonObject>().size
            suspend fun syncChat() = repeat(2) { sync("chat") }
            syncChat()
            assertEquals(0 to 1, talk(anna) to talk(ben))
            // Only with its first version.
            val (renewed, made) = ben.keys.all().first { it.id == "diary" }.versions
            assertTrue(renewed.created!! >= made.created!! && made.added!! >= made.created!!)
            val single = ben.keys.exportVersion("diary", made.id, "pass")
            ben.keys.removeVersion("diary", made.id)
            assertEquals(0, talk(ben))
            ben.keys.importKeys(single, "pass")
            assertEquals(1, talk(ben))
            ben.keys.removeLocal("diary")
            assertEquals(0, talk(ben))

            // The members of a chat.
            val group = chat.create(fieldsOf("name" to "Lunch"), readers = listOf())
            val first = chat.createWithReadersOf(group, fieldsOf("text" to "One"))
            assertTrue(runCatching { chat.addReadersWithoutHistory(group, "Ben Miller/Acme") }.isFailure)
            administration.setRule(AccessRule(AccessOperation.SNAPSHOT, "chat", everyone = true))
            syncChat()
            chat.addReadersWithoutHistory(group, "Ben Miller/Acme")
            syncChat()
            assertEquals(1, talk(ben))
            assertEquals(1, chat.readers(first)!!.count { !it.seesHistory })
            ben["chat"].createWithReadersOf(group, fieldsOf("text" to "Two"), idPrefix = "msg")
            chat.revealHistory(group, "Ben Miller/Acme")
            syncChat()
            assertEquals(3 to 0, talk(ben) to talk(anna))
            assertEquals(group to null, ben["chat"].readersOf(first) to chat.readersOf(group))
            chat.removeReaders(group, "Ben Miller/Acme")
            chat.renewReadersKey(group)
            assertEquals(false, chat.repairReaders(group))
            chat.createWithReadersOf(group, fieldsOf("text" to "Three"))
            syncChat()
            // The messages stay, the document of the chat goes.
            assertEquals(2, talk(ben))

            // Erased everywhere.
            administration.purge("notes", listOf(secret), "By mistake")
            val purge = administration.purges().single()
            assertEquals(listOf(secret) to "By mistake", purge.documents to purge.reason)
            assertTrue(purge.date > Instant.EPOCH.plusSeconds(1_000_000_000))
            sync("notes")
            assertEquals(1 to 1, count(anna) to count(cleo))

            // Links for guests.
            val guests = anna.guests
            assertNull(guests.access())
            guests.setAccess(GuestAccess())
            assertEquals(GuestAccess(), guests.access())
            val report = anna["notes"].create(fieldsOf("title" to "Report"))
            anna["notes"].addFile(report, "Hi".toByteArray(), "text/plain", "a.txt")
            val link = guests.createReadLink("notes", report, name = "Anna", pin = "4711", days = 14, limit = 5).link
            val info = Guests.read("https://example.org/guest#$link")
            assertEquals("Anna" to false, info.name to info.isUpload)
            try { Guests.open(link, "0000"); fail("nothing went wrong") } catch (e: GuestRefused) { assertTrue(!e.isLocked && e.attemptsLeft!! > 0) }
            val content = Guests.open(link, "4711")
            assertEquals("Report" to "a.txt", content.fields["title"]!!.jsonPrimitive.content to content.files.single().fileName)
            assertEquals("Hi", String(content.files.single().data))
            val upload = guests.createUploadLink("gfolders_in", listOf("Ben Miller/Acme"), name = "Anna", pin = "4711", days = 14, limit = 5)
            val file = GuestFile("b.bin", data = ByteArray(100_000))
            val sent = Guests.send(upload.link, "4711", "application", fieldsOf("title" to "From outside"), listOf(file))
            sync("gfolders_in")
            val got = ben["gfolders_in"].document<JsonObject>(sent)!!
            assertEquals("From outside" to "application", got["title"]!!.jsonPrimitive.content to got["type"]!!.jsonPrimitive.content)
            val mine = guests.links().single { it.isUpload }
            assertTrue(mine.id == upload.id && !mine.isRevoked && mine.until > Instant.now())
            assertEquals(1L, guests.usage(mine)!!.documents)
            guests.setPin(mine, "0815")
            try { Guests.send(upload.link, "4711", "application", fieldsOf()); fail("nothing went wrong") } catch (_: GuestRefused) {}
            guests.revoke(mine)
            assertTrue(guests.links().any { it.isUpload && it.isRevoked })

            // What programs do.
            val audience = Audience(groups = listOf("Sales"))
            val provisioning = anna.provisioning
            provisioning.publishApp(PublishedApp("crm", title = "Customers", data = fieldsOf("url" to "https://example.org"), audience = audience))
            provisioning.publishSyncSetup(SyncSetup("sales", databases = listOf("customers"), isRequired = true, audience = audience))
            provisioning.setService(Service.LLM, fieldsOf("denyUse" to true))
            administration.setGroupMail("Sales", "sales@example.org")
            val mailbox = administration.createTeamMailbox("Sales")
            sync()
            assertEquals("https://example.org", provisioning.apps().single().data.jsonObject["url"]!!.jsonPrimitive.content)
            assertEquals(0 to "Customers", provisioning.myApps().size to cleo.provisioning.myApps().single().title)
            assertEquals(listOf(SyncedDatabase("customers", true)), cleo.provisioning.myDatabases())
            assertEquals(JsonPrimitive(true), cleo.provisioning.service(Service.LLM)!!["denyUse"])
            assertEquals(listOf(GroupMail("sales", "sales@example.org")), cleo.administration.groupMails())
            assertEquals(listOf(TeamMailbox("sales", mailbox)), cleo.administration.teamMailboxes())
            provisioning.publishSyncSetup(provisioning.syncSetups().single().copy(isRequired = false))
            provisioning.withdrawSyncSetup("sales")
            provisioning.withdrawApp("crm")
            provisioning.setService(Service.LLM, null)
            administration.setGroupMail("Sales", null)
            administration.removeTeamMailbox("Sales")
            assertTrue(provisioning.apps().isEmpty() && provisioning.syncSetups().isEmpty() && administration.teamMailboxes().isEmpty())
            assertNull(provisioning.service(Service.LLM))

            // Servers and databases.
            administration.distrustServer(administration.trustedServers().single())
            assertTrue(administration.trustedServers().isEmpty())
            administration.trustServer(url)
            administration.setAllowedDatabases(listOf("notes"))
            assertEquals(listOf("notes"), administration.allowedDatabases())
            fails { anna["other"].create(fieldsOf()) }
            administration.setAllowedDatabases(null)
            assertNull(administration.allowedDatabases())
            for (team in listOf(anna, ben, cleo)) team.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    private suspend fun join(name: String, at: File): Tenant {
        Tenant.askToJoin(at, System.getenv("MINDOODB_LINK")!!, "$name ${UUID.randomUUID()}/Acme", "secret", "Mac")
        return withTimeout(40_000) {
            var team: Tenant? = null
            while (team == null) { delay(3000); team = Tenant.enter(at, "secret") }
            team
        }
    }
    /** With a server: `cargo run --release -p mdb-server --example team -- DIR` prints a link and lets everyone in. */
    @Test fun joiningAndSyncing() = runBlocking {
        assumeTrue(System.getenv("MINDOODB_LINK") != null)
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val eva = join("Eva", File(dir, "eva"))
            val steps = mutableListOf<Double>()
            val result = eva.sync("notes") { steps += it.fraction }
            assertTrue(result.received > 0u && !result.cancelled && steps.last() == 1.0)
            assertEquals(steps.sorted(), steps)
            assertTrue(eva["notes"].query<JsonObject>(obj("{}")).isNotEmpty())
            val cancelled = launch { eva.sync() }
            delay(1)
            cancelled.cancelAndJoin()
            eva.sync()

            // Without the server.
            val ben = join("Ben", File(dir, "ben"))
            eva.startDirect("Eva's Mac", Reach.MACHINE)
            ben.startDirect("Ben's Mac", Reach.MACHINE)
            assertTrue(eva.isDirect)
            for (team in listOf(eva, ben, eva)) team.sync("notes")
            val id = eva["notes"].create(obj("""{ "title": "Directly" }"""))
            val device = withTimeout(10_000) {
                var found: Device? = null
                while (found == null) { delay(100); found = ben.devices().find { it.label == "Eva's Mac" && it.isNearby } }
                found
            }
            assertTrue(device.name.startsWith("cn=Eva") && !device.isMine)
            assertEquals(1u, ben.syncWith(device, "notes").received)
            assertEquals("Directly", ben["notes"].document<JsonObject>(id)!!["title"]!!.jsonPrimitive.content)
            eva.stopDirect()
            fails { ben.syncWith(device) }
            ben.stopDirect()
            ben.close()
            eva.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun drafts() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")
            val films = team["films"]
            val alien = films.create(fieldsOf("title" to "Alien", "year" to 1979))
            val cats = films.create(fieldsOf("title" to "Cats"))
            val seen = fieldsOf("set" to mapOf("seen" to true))
            assertEquals(BulkChange(listOf(alien, cats), listOf("none")), films.changeAll(listOf(alien to seen, "none" to seen, cats to seen)))
            films.delete(cats)
            assertEquals(BulkChange(listOf(cats), listOf(alien)), films.undeleteAll(listOf(alien, cats)))
            val draft = team.createDraft("Clean up")
            assertEquals("Clean up", draft.label)
            val changed = draft["films"]
            changed.update(alien, fieldsOf("title" to "Aliens"))
            changed.delete(cats)
            changed.create(fieldsOf("title" to "Dune"))
            suspend fun titles(db: Database) = db.query<JsonObject>(sortBy = listOf(Sort.ascending("title"))).map { it.fields["title"]!!.jsonPrimitive.content }
            assertEquals(listOf("Aliens", "Dune"), titles(changed))
            assertEquals(listOf("Alien", "Cats"), titles(films))
            val before = films.changedDocuments<JsonObject>(limit = 1)
            assertTrue(before.docs.size == 1 && before.more)
            val rest = films.changedDocuments<JsonObject>(before.next)
            assertEquals(listOf(cats to JsonPrimitive("Cats")), rest.docs.map { it.id to it.fields!!["title"] })
            val all = draft.changes().single()
            assertEquals(listOf("films", 1, 1, 1), listOf(all.name, all.created, all.changed, all.deleted))
            assertEquals(DraftDocument(alien, DraftKind.CHANGED), all.docs.first())
            val field = draft.difference("films", alien).fields.single()
            assertEquals(listOf("title", JsonPrimitive("Alien"), JsonPrimitive("Aliens")), listOf(field.field, field.before, field.after))
            assertTrue(!draft.commit("films", listOf(alien)))
            draft.discard("films", listOf(cats))
            assertEquals(listOf(draft.id), team.drafts().map { it.id })
            assertTrue(draft.commit())
            assertEquals(listOf("Aliens", "Cats", "Dune"), titles(films))
            assertTrue(team.drafts().isEmpty())
            assertEquals(2, films.changedDocuments<JsonObject>(rest.next).docs.size)
            fails { titles(changed) }
        } finally {
            dir.deleteRecursively()
        }
        Unit
    }

    @Test fun agentsAndHistory() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")
            val deals = team["deals"]
            assertEquals(null, deals.historySetup())
            assertTrue(runCatching { deals.agentRuns() }.isFailure)
            val setup = HistorySetup(listOf("state", "amount"), coalesceAgentRuns = true, retentionDays = 30.0)
            deals.setHistorySetup(setup)
            assertEquals(setup, deals.historySetup())

            val start = java.time.Instant.now()
            val id = deals.create(fieldsOf("state" to atomic("open"), "amount" to 5), idPrefix = "deal")
            deals.create(fieldsOf("state" to atomic("open")))
            assertTrue(id.startsWith("deal_"))
            assertTrue(runCatching { deals.create(fieldsOf(), idPrefix = "Deal!") }.isFailure)
            assertEquals(listOf(id), deals.query<JsonObject>(idPrefix = "deal").map { it.id })
            delay(5)
            val agent = Agent("mcp", tool = "deals/close", model = "large", runId = "r1")
            val draft = team.createDraft()
            draft["deals"].asAgent(agent).edit(id) { set("state", atomic("won")) }
            assertTrue(draft.commit())
            delay(5)
            val confirmed = Agent("mcp", confirmed = true)
            deals.asAgent(confirmed).update(id, fieldsOf("amount" to 7))
            assertTrue(runCatching { deals.asAgent(Agent("")).create(fieldsOf()) }.isFailure)
            assertEquals(listOf(null, agent, confirmed), deals.history(id).changes.map { it.agent })

            val end = java.time.Instant.now().plusMillis(2)
            fun values(rows: HistoryRows) = rows.rows.map { it.value.jsonPrimitive.content }
            val found = deals.queryHistory(docId = id, fields = listOf("state"))
            assertEquals(Triple(2, HistoryCoverage.PARTIAL, listOf("open", "won")), Triple(found.total, found.coverage, values(found)))
            val won = found.rows.last()
            assertEquals(listOf(won.validFrom, null), found.rows.map { it.validTo })
            assertEquals(agent to "cn=anna/o=team", won.agent to won.by)
            assertEquals(listOf("open"), values(deals.queryHistory(HistoryTime.asOf(won.validFrom), id, listOf("state"))))
            assertEquals(listOf("7", "won"), values(deals.queryHistory(byAgent = true, newestFirst = true)))

            val last = deals.agentRuns(limit = 1)
            assertTrue(last.runs.single().confirmed && last.runs.single().runId == null)
            val before = deals.agentRuns(from = start, after = last.next)
            assertEquals(Triple("r1", id, null), Triple(before.runs.single().runId, before.runs.single().docs.single().docId, before.next))

            val times = deals.durations("state", start, end, idPrefix = "deal").values
            assertEquals(setOf(JsonPrimitive("open"), JsonPrimitive("won")), times.map { it.value }.toSet())
            assertTrue(times.all { it.count == 1 && it.docs == 1 && it.totalMs > 0 })
            val ways = deals.transitions("state", start, end).transitions
            assertTrue(ways.any { it.from == JsonPrimitive("open") && it.to == JsonPrimitive("won") && it.avgAfterMs!! > 0 })
            val sum = fieldsOf("sum" to fieldsOf("op" to "sum", "field" to "amount"))
            val point = deals.trend(Bucket.day, start, end, where = field("state") eq "won", groupBy = "state", totals = sum).points.last()
            assertEquals(Triple(JsonPrimitive("won"), 1, 7.0), Triple(point.key, point.count, point.totals["sum"]!!.jsonPrimitive.content.toDouble()))
            val stats = deals.changeStats(ChangesBy.AGENT, start, end, idPrefix = "deal").stats
            assertEquals("agent" to 2, stats[0].key to stats[0].changes)

            val first = deals.scanEntries(limit = 1)
            assertEquals(Triple(true, "cn=anna/o=team", null), Triple(first.more, first.entries[0].by, first.entries[0].receivedAt))
            val rest = deals.scanEntries(first.next)
            assertTrue(!rest.more && (first.entries + rest.entries).count { it.docId == id } == 3)
            assertTrue(deals.scanEntries(rest.next).entries.isEmpty())
            deals.setHistorySetup(null)
            assertEquals(null, deals.historySetup())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun moreWithDocuments() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")
            val (notes, others, again) = listOf(team["notes"], team["others"], team["again"])
            val mine = notes.create(fieldsOf("title" to "Mine"), readers = emptyList())
            assertEquals(listOf(false), notes.readers(mine)!!.map { it.isDevice })
            assertTrue(runCatching { notes.addReaders(mine, "nobody/team") }.isFailure)
            val id = notes.create(fieldsOf("title" to "One", "state" to atomic("new")))
            assertEquals(null, notes.readers(id))

            delay(5)
            val before = java.time.Instant.now()
            delay(5)
            val seen = notes.text(id, "title")
            for (state in listOf("done", "late")) notes.edit(id, seen) { set("state", atomic(state)) }
            val conflict = notes.conflicts(id).single()
            assertEquals("state" to setOf(JsonPrimitive("done"), JsonPrimitive("late")), conflict.field to conflict.values.toSet())
            notes.update(id, fieldsOf("state" to atomic("done")))
            assertTrue(notes.conflicts(id).isEmpty())
            assertEquals(JsonPrimitive("new"), notes.asOf(before).document<JsonObject>(id)!!["state"])
            assertEquals(null, notes.asOf(before, confirmed = true).document<JsonObject>(id))
            assertTrue(runCatching { notes.asOf(before).create(fieldsOf()) }.isFailure)

            val copy = notes.copy(id, others)
            assertTrue(copy != id && others.document<JsonObject>(copy)!!["title"] == JsonPrimitive("One"))
            assertEquals(id, notes.copy(id, others, keepId = true, history = true))
            notes.addFile(id, byteArrayOf(1, 2, 3), "application/pdf", "a.pdf")
            assertEquals(listOf(id), again.importDocuments(notes.exportDocuments(listOf(id))))
            assertEquals(3L, again.files(id).single().size)

            notes.enableSearch(files = true)
            assertEquals(1, notes.readFiles { error("broken") })
            assertEquals(0, notes.readFiles { "cucumber ${notes.readFile(it.docId, it.id).size} ${it.fileName}" })
            assertEquals(listOf(id), notes.search("cucumber").map { it.id })
            team.close()
            Tenant.delete(File(dir, "t"))
            assertTrue(!Tenant.exists(File(dir, "t")))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun vectors() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val films = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")["films"]
            films.create(fieldsOf("title" to "Cat", "year" to 1990, "meaning" to floatArrayOf(1f, 0f, 0.1f)))
            films.create(fieldsOf("title" to "Dog", "year" to 2000, "meaning" to floatArrayOf(1f, 0.8f, 0f)))
            films.create(fieldsOf("title" to "Car", "year" to 2010, "meaning" to floatArrayOf(0f, 1f, 0f)))
            films.enableSearch(vectors = listOf("meaning"))
            val near = Near("meaning", floatArrayOf(1f, 0f, 0f), limit = 2)
            fun titles(rows: List<Doc<JsonObject>>) = rows.map { it.fields["title"]!!.jsonPrimitive.content }
            val found = films.query<JsonObject>(near = near)
            assertEquals(listOf("Cat", "Dog"), titles(found))
            assertEquals(0.995, found[0].nearness!!, 0.01)
            assertEquals(listOf("Dog", "Car"), titles(films.query<JsonObject>(where = field("year") gt 1995, near = near)))
        } finally {
            dir.deleteRecursively()
        }
        Unit
    }

    @Test fun places() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val sites = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")["sites"]
            sites.create(fieldsOf("title" to "Tower", "lat" to 52.5208, "lng" to 13.4094))
            sites.create(fieldsOf("title" to "Gate", "lat" to 52.5163, "lng" to 13.3777, "year" to 1791))
            sites.create(fieldsOf("title" to "Lagoon", "at" to fieldsOf("y" to -17.8, "x" to 179.9)))
            suspend fun titles(geo: Geo, where: Filter? = null, sortBy: List<Sort> = emptyList()) =
                sites.query<JsonObject>(where, sortBy, geo = geo).map { it.fields["title"]!!.jsonPrimitive.content }
            val near = sites.query<JsonObject>(geo = Geo.around(52.52, 13.405, radius = 1000.0))
            assertEquals(1, near.size)
            assertEquals(311.0, near[0].distance!!, 5.0)
            assertEquals(listOf("Tower", "Gate"), titles(Geo.around(52.52, 13.405)))
            assertEquals(listOf("Gate"), titles(Geo.around(52.52, 13.405), field("year").exists(), listOf(Sort.distance)))
            sites.enableQueries("at.y", "at.x", indexes = listOf(listOf("lat", "lng")))
            assertEquals(listOf("Tower"), titles(Geo.around(52.52, 13.405, radius = 1000.0)))
            assertEquals(listOf("Lagoon"), titles(Geo.within(south = -20.0, west = 170.0, north = 0.0, east = -170.0).fields("at.y", "at.x")))
        } finally {
            dir.deleteRecursively()
        }
        Unit
    }

    @Test fun documentsThatBelongTogether() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "Our team", "anna/team", "secret")
            val invoices = team["invoices"]
            val acme = team["customers"].create(fieldsOf("name" to "Acme"))
            val invoice = invoices.create(fieldsOf("total" to 120, "customer" to acme))
            invoices.create(fieldsOf("invoice" to invoice, "amount" to 80))
            val found = invoices.query<JsonObject>(field("total") gt 100, more = obj("""{
                "include": { "customer": { "db": "customers", "cardinality": "one", "localKey": "customer" },
                    "lines": { "cardinality": "many", "filter": "v.eq(v.field('invoice'), v.parentDocId())" } },
                "related": { "sum": { "filter": "v.eq(v.field('invoice'), v.parentDocId())", "totals": { "open": { "op": "sum", "field": "amount" } } } }
            }""")).single()
            assertEquals("Acme", found.includes!!["customer"]!!.jsonObject["fields"]!!.jsonObject["name"]!!.jsonPrimitive.content)
            assertEquals(1, found.includes!!["lines"]!!.jsonArray.size)
            assertEquals(80, found.related!!["sum"]!!.jsonObject["totals"]!!.jsonObject["open"]!!.jsonPrimitive.int)
        } finally {
            dir.deleteRecursively()
        }
        Unit
    }
}
