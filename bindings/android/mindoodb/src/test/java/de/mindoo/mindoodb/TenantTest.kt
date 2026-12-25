package de.mindoo.mindoodb

import java.io.File
import java.nio.file.Files
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import uniffi.mindoodb_ffi.MindooException
import uniffi.mindoodb_ffi.Storage

@Serializable data class Person(val name: String, val country: String, val age: Int)

class TenantTest {
    private fun obj(s: String) = Json.decodeFromString<JsonObject>(s)
    private suspend fun fails(f: suspend () -> Unit) {
        try { f() } catch (_: MindooException) { return }
        fail("nothing went wrong")
    }

    @Test fun everythingOnOneDevice() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            val team = Tenant.create(File(dir, "t"), "team", "cn=anna/o=team", "secret")
            assertTrue(Tenant.exists(File(dir, "t")) && team.id == "team" && team.isAdmin && team.server == null)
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
            val closed = people.view(design, "by country")
            assertEquals(listOf("France", "Spain"), closed.rows.map { it.value!!.jsonPrimitive.content })
            assertEquals(76.0, closed.rows[1].totals["age"]!!, 0.0)
            val open = people.view(design, "by country", ViewPage(toggled = setOf(closed.rows[1].entry)))
            assertEquals(listOf("1", "2", "2.1", "2.2"), open.rows.map { it.place })
            assertTrue(open.rows[1].isOpen && open.next == null)

            people.enableSearch("name")
            assertEquals(listOf(ada), people.search("zo").map { it.docId })
            val changes = people.history(ada).changes
            val first = changes[changes.size - 2]
            assertEquals("cn=anna/o=team", first.by)
            assertEquals("Ada", people.documentAfter<Person>(ada, first)!!.name)
            people.restore(ada, first)
            assertEquals("Ada", people.document<Person>(ada)!!.name)

            val file = people.addFile(ada, "hello".toByteArray(), "text/plain", "a.txt")
            assertEquals(listOf("a.txt"), people.files(ada).map { it.fileName })
            assertArrayEquals("el".toByteArray(), people.readFile(ada, file, 1, 3))
            people.saveFile(ada, file, File(dir, "copy"))
            assertEquals("hello", File(dir, "copy").readText())
            team.pause()
            team.close()
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun wrongPassword() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            Tenant.create(File(dir, "t"), "team", "cn=anna/o=team", "secret", Storage.FILES).close()
            fails { Tenant.open(File(dir, "t"), "wrong") }
            Tenant.open(File(dir, "t"), "secret").close()
            fails { Tenant.askToJoin(File(dir, "u"), "nonsense", "x", "y", "z") }
        } finally {
            dir.deleteRecursively()
        }
    }
}
