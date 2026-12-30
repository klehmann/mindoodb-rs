package de.mindoo.mindoodb.snippets

import de.mindoo.mindoodb.*
import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.time.*
import java.util.Date
import kotlinx.coroutines.*
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@Serializable data class Film(val title: String)
@Serializable data class Item(val title: String)
@Serializable data class Invoice(val type: String)
@Serializable data class Site(val title: String)

// Android is not there on this computer.
private class ContentResolver(val bytes: ByteArray) { fun openInputStream(uri: String): InputStream? = bytes.inputStream().takeIf { uri == "picked" } }
private object BitmapFactory { fun decodeByteArray(bytes: ByteArray, from: Int, count: Int) = String(bytes, from, count) }

private var bar = 0f
private val lists = mutableListOf<Int>()
private var hasButton = false
private fun showList(rows: List<Doc<Item>>) { lists.add(rows.size) }
private fun showEditButton() { hasButton = true }
private fun userConfirmed(device: String, code: String) = device.isNotEmpty() && code.isNotEmpty()
private fun JsonObject?.text(name: String) = this?.get(name)?.jsonPrimitive?.content

class SnippetsRun {
    private suspend fun until(what: String, done: suspend () -> Boolean) {
        repeat(200) { if (done()) return; delay(100) }
        error("not in time: $what")
    }

    private suspend fun theSheets(team: Tenant, theSheet: String, root: File, password: String, server: String) {
        delay(62_000) // the server lets an address ask ten times in a minute
        val sheetPassword = "my first school"; val pages = mutableListOf<String>()
        fun printPage(code: String) { pages.add(code) }
        var printedCode = theSheet
        val sheetText = run {
            val anna = team; val directory = File(root, "fromSheet")
            //@ recoverySheet
            assertTrue(back!!.isApproved())
            back.close()
            pages.removeAt(pages.lastIndex)
        }
        team.sync()
        // Two came back that nobody uses. `share` would ask about them. The other ones here are the rescue devices.
        for (d in team.ownDevices()) if (d.label.startsWith("Anna's new")) team.removeOwnDevice(d)
        suspend fun device(at: String, label: String) = Tenant.requestToJoin(File(root, at), "Anna Smith/Acme", password, label)
        team.addOwnDevice(device("tablet2", "Anna's tablet"))
        val tablet = Tenant.enter(File(root, "tablet2"), password, server)!!
        tablet.sync()
        run {
            //@ openWithSheet
            assertEquals(AdminAccess.LOCKED, tablet.adminKey.state().access)
        }
        val phone = team
        phone.adminKey.lock()
        run {
            val request = device("laptop", "Anna's laptop")
            //@ laterDevice
            assertTrue("Anna's laptop" in devices && pages.isEmpty())
        }
        phone.adminKey.lock()
        run {
            //@ lostDevice
            assertTrue("Anna's laptop" in sheet.devices && "Anna's tablet" !in sheet.devices)
            printedCode = sheet.code
        }
        assertTrue(runCatching { tablet.sync() }.isFailure)
        run {
            delay(62_000)
            val directory = File(root, "lost"); var access: AdminAccess? = null
            //@ adminBack
            //@@ open(printedCode)\n ==> open(printedCode)\n    access = phone.adminKey.state().access; phone.close()\n
            assertEquals(AdminAccess.OPEN, access)
        }
        tablet.close()
        team.sync()
        team.adminKey.open(printedCode)
    }

    @Test fun theSnippets() = runBlocking {
        val server = System.getenv("MINDOODB_SERVER_URL")!!
        val identityFile = File(System.getenv("MINDOODB_SERVER_USER")!!).readText()
        val identityPassword = System.getenv("MINDOODB_SERVER_PASSWORD")!!
        val root = Files.createTempDirectory("mindoodb").toFile()
        val password = "secret"
        try {
            run {
                val filesDir = root
                //@ create
                assertTrue(team.isAdmin)
                team.close()
            }
            var opened = false
            run {
                val directory = File(root, "team")
                //@ open
                //@@ \n} ==> \n    opened = team.isAdmin; team.close()\n}
            }
            assertTrue(opened)
            val team = Tenant.open(File(root, "team"), password)
            run {
                //@ publish
            }
            team["shopping"].create(fieldsOf("title" to "Milk"))
            team.sync("shopping")
            var theLink = ""
            run {
                //@ invite
                theLink = link
            }
            run {
                val directory = File(root, "ben"); val link = theLink
                //@ ask
                assertEquals(listOf(code), team.joinRequests().map { it.code })
            }
            run {
                //@ approve
                assertTrue(team.joinRequests().isEmpty())
            }
            run {
                val directory = File(root, "ben")
                //@ enter
            }
            val ben = Tenant.open(File(root, "ben"), password)
            assertEquals(listOf("Milk"), ben["shopping"].query<Item>().map { it.fields.title })
            val carla = run {
                val directory = File(root, "carla")
                //@ request
                //@@ Ben Miller ==> Carla Jones
                assertTrue(bens!!.isApproved())
                bens
            }
            var theSheet = ""
            run {
                val directory = File(root, "tablet"); val phone = team
                //@ device
                assertTrue(tablet!!.isApproved())
                fun printPage(code: String) { theSheet = code }
                assertEquals(listOf("Anna's tablet"), phone.ownDevices().map { it.label })
                //@ shareAdminKey
                tablet.sync()
                //@ openAdminKey
                //@@ // On the phone, after a sync. ==> phone.sync()\n//
                //@@ // On the tablet, after a sync: ==> tablet.sync()
                assertEquals(AdminAccess.OPEN, tablet.adminKey.state().access)
                tablet.sync()
                phone.sync()
                tablet.close()
            }
            team.adminKey.open(theSheet)
            run {
                val phone = team
                //@ removeDevice
                assertTrue(phone.ownDevices().isEmpty())
            }
            run {
                val anna = team
                for (t in listOf(carla, ben, anna)) t.sync() // brings the public keys of the two
                //@ contacts
                //@@ "Cleo Jones/Acme", "Dora Lee/Acme" ==> "Carla Jones/Acme"
                for (t in listOf(carla, ben)) t.sync()
                val (textOfBen, passwordOfBen) = ben.recovery.help("Anna Smith/Acme")
                val (textOfCleo, passwordOfCleo) = carla.recovery.help("Anna Smith/Acme")
                val directory = File(root, "back")
                //@ comeBack
                assertTrue(back!!.isApproved())
                back.close()
                team.sync()
            }
            theSheets(team, theSheet, root, password, server)

            run {
                //@ write
                assertEquals("Milk", note.text("title"))
                assertEquals("true", notes.document<JsonObject>(id).text("done"))
            }
            run {
                val films = team["films"]; val id = films.create(fieldsOf("title" to "The Sea"))
                //@ edit
                val film = films.document<JsonObject>(id)!!
                assertEquals(listOf("1", "blue", "Eva"), listOf(film.text("likes"), film["tags"]!!.jsonArray[0].jsonPrimitive.content, film["cast"]!!.jsonObject.text("lead")))
            }
            run {
                val notes = team["live"]
                notes.create(fieldsOf("title" to "Milk", "done" to false))
                val watching = launch {
                    //@ live
                }
                until("the first list") { lists == listOf(1) }
                notes.create(fieldsOf("title" to "Bread", "done" to false))
                until("the second list") { lists.last() == 2 }
                watching.cancelAndJoin()
            }
            run {
                ben["shopping"].create(fieldsOf("title" to "Tea"))
                ben.sync("shopping")
                val watching = launch {
                    //@ sync
                }
                until("the first sync") { team["shopping"].query<Item>().size == 2 }
                until("the progress") { bar == 1f }
                delay(1000)
                ben["shopping"].create(fieldsOf("title" to "Jam"))
                ben.sync("shopping")
                until("the news of the server") { team["shopping"].query<Item>().size == 3 }
                watching.cancelAndJoin()
            }
            run {
                val trips = team["trips"]; val trip = trips.create(fieldsOf("title" to "Lisbon"))
                val contentResolver = ContentResolver("a picture".toByteArray()); val uri = "picked"
                //@ files
                assertEquals("a picture", image)
                assertEquals(listOf("tram.jpg"), trips.files(trip).map { it.fileName })
            }
            run {
                val id = team["deals"].create(fieldsOf("state" to atomic("open"), "amount" to 2000)); val run = "r1"
                //@ agents
                assertEquals(listOf(null, agent), team["deals"].history(id).changes.map { it.agent })
                //@ fieldHistory
                assertEquals(listOf(0, 2, 2), listOf(then.rows.size, times.values.size, ways.transitions.size))
                assertEquals("2000.0", weeks.points.last().totals["sum"]!!.jsonPrimitive.content.toDouble().toString())
                assertEquals(listOf(1), people.stats.map { it.changes })
                assertEquals(listOf("r1"), deals.agentRuns().runs.map { it.runId })
            }
            run {
                val id = team["products"].create(fieldsOf("title" to "Pen", "price" to 10))
                //@ drafts
                assertEquals("12", team["products"].document<JsonObject>(id).text("price"))
            }
            run {
                val db = team["cinema"]
                for ((title, likes) in listOf("The Sea" to 1, "Deep sea" to 12, "By the sea" to 30, "Land" to 40)) db.create(fieldsOf("title" to title, "likes" to likes))
                //@ query
                assertEquals(listOf("By the sea", "Deep sea"), films.map { it.fields.title })
            }
            run {
                for (amount in listOf(1, 3)) team["orders"].create(fieldsOf("region" to "North", "amount" to amount))
                //@ aggregate
                val totals = sales["groups"]!!.jsonArray[0].jsonObject["totals"]!!.jsonObject
                assertEquals(listOf(4.0, 2.0), listOf("revenue", "average").map { totals[it]!!.jsonPrimitive.double })
            }
            run {
                val db = team["papers"]
                db.create(fieldsOf("title" to "Invoice 1", "open" to true))
                db.create(fieldsOf("title" to "Letter", "text" to "with an invoice", "open" to false))
                db.create(fieldsOf("title" to "Card", "open" to true))
                //@ search
                assertEquals(2, hits.size)
                assertEquals(listOf("Invoice 1"), open.map { it.fields.title })
            }
            run {
                val people = team["people"]
                for ((name, country, age) in listOf(Triple("Eva", "France", 30), Triple("Luc", "France", 40), Triple("Ana", "Spain", 20))) {
                    people.create(fieldsOf("name" to name, "country" to country, "age" to age))
                }
                //@ view
                assertEquals(listOf("France", "Spain"), closed.rows.map { it.value!!.jsonPrimitive.content })
                assertEquals(70.0, closed.rows[0].totals["age"]!!, 0.0)
                assertEquals(listOf("Ana"), open.rows.drop(2).map { it.values.text("name") })
                //@ rows
                assertEquals(5, page.rows.size)
            }
            run {
                val customer = team["customers"].create(fieldsOf("name" to "Acme"))
                val invoice = team["invoices"].create(fieldsOf("type" to "invoice", "customer" to customer))
                team["invoices"].create(fieldsOf("type" to "line", "invoice" to invoice))
                //@ related
                assertEquals("Acme", found.single().includes!!["customer"]!!.jsonObject["fields"]!!.jsonObject.text("name"))
                assertEquals(1, found[0].includes!!["lines"]!!.jsonArray.size)
            }
            run {
                val db = team["meaning"]; val numbers = floatArrayOf(1f, 0f, 0.5f); val question = floatArrayOf(1f, 0.1f, 0.4f)
                //@ near
                assertEquals(listOf("Sea"), found.map { it.fields.title })
                assertTrue(found[0].nearness!! > 0.9)
            }
            run {
                val db = team["map"]
                db.create(fieldsOf("title" to "Tower", "lat" to 52.5208, "lng" to 13.4094))
                db.create(fieldsOf("title" to "Open", "open" to true, "lat" to 52.521, "lng" to 13.41))
                //@ map
                assertEquals(listOf("Open"), near.map { it.fields.title })
                assertEquals(2, onMap.size)
            }
            run {
                val db = team["past"]; val id = db.create(fieldsOf("title" to "Milk", "open" to true))
                delay(30); val mark = Instant.now(); delay(30)
                db.update(id, fieldsOf("title" to "Ruined"))
                run {
                    //@ history
                    assertEquals(2, history.changes.size); assertNull(more)
                    val change = history.changes[0]
                    db.delete(id)
                    run {
                        //@ version
                        assertEquals("Milk", before?.title)
                    }
                    //@ restore
                    assertEquals("Milk", db.document<Item>(id)?.title)
                }
                db.update(id, fieldsOf("title" to "Ruined again"))
                //@ timeTravel
                //@@ Instant.now().minus(Duration.ofDays(1)) ==> mark
                assertEquals(listOf("Milk"), then.map { it.fields.title })
                //@ bringBack
                assertEquals("Milk", db.document<Item>(id)?.title)
            }
            run {
                val notes = team["notes"]
                carla.sync() // brings her public key
                team.sync()
                run {
                    //@ readers
                    assertEquals(3, people?.size)
                    team.sync("notes")
                    for (reader in listOf(ben, carla)) {
                        reader.sync("notes")
                        assertEquals("Salaries", reader["notes"].document<Item>(id)?.title)
                    }
                }
                val note = notes.query<Item>().first { it.fields.title == "Milk" }
                //@ rights
                assertTrue(hasButton)
                for ((reader, may) in listOf(ben to true, carla to false)) {
                    reader.sync("notes")
                    assertEquals(may, reader["notes"].can(AccessOperation.CHANGE, note.id))
                }
                //@ leave
                assertTrue(runCatching { ben.sync() }.isFailure)
                carla.sync()
            }
            for (t in listOf(team, ben, carla)) t.close()
            run {
                val filesDir = File(root, "quick"); var count = 0
                val watching = launch {
                    //@ quickstart
                    //@@ println(it.size) ==> count = it.size
                }
                until("the list of the quickstart") { count == 1 }
                watching.cancelAndJoin()
            }
        } finally {
            root.deleteRecursively()
        }
        println("SNIPPETS ALL RAN")
    }
}
