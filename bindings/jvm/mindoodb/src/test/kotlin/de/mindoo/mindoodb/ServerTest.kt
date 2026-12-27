package de.mindoo.mindoodb

import java.io.File
import java.nio.file.Files
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Test

/** What a server does and an app does not. */
class ServerTest {
    /** Many people at once, and for each of them many requests. */
    @Test fun manyPeopleInOneProcess() = runBlocking {
        val dir = Files.createTempDirectory("mindoodb").toFile()
        try {
            withContext(Dispatchers.Default) {
                val teams = (0 until 20).map { n -> async { Tenant.create(File(dir, "$n"), "Team $n", "Person $n/Acme", "secret $n") } }.awaitAll()
                (0 until 400).map { n -> async { teams[n % 20]["notes"].create(fieldsOf("team" to n % 20, "n" to n)) } }.awaitAll()
                teams.forEachIndexed { n, team ->
                    val found = team["notes"].query<kotlinx.serialization.json.JsonObject>(where = field("team") eq n)
                    assertEquals(20, found.size)
                    assertEquals(20, team["notes"].query<kotlinx.serialization.json.JsonObject>().size)
                }
                teams.forEach { it.close() }
                // After a restart, each with a password of their own.
                val again = (0 until 20).map { n -> async { Tenant.open(File(dir, "$n"), "secret $n") } }.awaitAll()
                assertEquals((0 until 20).map { "Team $it" }, again.map { it.label() })
                again.forEach { it.close() }
                assertEquals(true, runCatching { Tenant.open(File(dir, "1"), "secret 2") }.exceptionOrNull() is MindooException)
            }
        } finally {
            dir.deleteRecursively()
        }
    }
}
