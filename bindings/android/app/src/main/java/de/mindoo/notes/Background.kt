package de.mindoo.notes

import android.content.Context
import android.text.format.DateUtils
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import de.mindoo.mindoodb.ErrorKind
import de.mindoo.mindoodb.MindooException
import de.mindoo.mindoodb.Tenant
import de.mindoo.mindoodb.kind
import java.io.File
import java.util.concurrent.TimeUnit
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Gets what is new while the app is not open. Without the password, so it also works in an app that asks for a finger
 * before it opens the tenant: with a key that only fetches, see [Tenant.fetchKey]. What comes stays encrypted until then.
 */
object Background {
    const val NAME = "fetch"
    private const val LAST = "last fetch"

    fun directory(context: Context) = File(context.filesDir, "mindoodb")
    private fun prefs(context: Context) = context.getSharedPreferences("background", Context.MODE_PRIVATE)
    private val key = Secret("fetch key")

    /** Whenever the tenant is open, so that the key is good for 30 more days. */
    suspend fun renew(context: Context, tenant: Tenant) = withContext(Dispatchers.IO) {
        val old = key.read(context)
        val new = tenant.fetchKey(old)
        if (new != old) key.write(context, new)
        // Every 15 minutes is as often as Android allows. It waits for a network, and longer while the phone sleeps.
        val work = PeriodicWorkRequestBuilder<Fetch>(15, TimeUnit.MINUTES)
            .setConstraints(Constraints(requiredNetworkType = NetworkType.CONNECTED))
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 1, TimeUnit.MINUTES).build()
        WorkManager.getInstance(context).enqueueUniquePeriodicWork(NAME, ExistingPeriodicWorkPolicy.KEEP, work)
    }
    suspend fun stop(context: Context, tenant: Tenant?) {
        forget(context)
        tenant?.stopFetching()
    }
    fun forget(context: Context) {
        key.delete(context)
        WorkManager.getInstance(context).cancelUniqueWork(NAME)
    }
    fun key(context: Context) = key.read(context)

    /** To show that it works. */
    fun last(context: Context): String? = prefs(context).getString(LAST, null)?.let {
        val (at, what) = it.split(" ", limit = 2)
        "In the background, ${DateUtils.getRelativeTimeSpanString(at.toLong(), System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS)}: $what"
    }
    fun note(context: Context, what: String) = prefs(context).edit().putString(LAST, "${System.currentTimeMillis()} $what").apply()
}

class Fetch(context: Context, parameters: WorkerParameters) : CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val context = applicationContext
        try {
            val key = Background.key(context) ?: return@withContext Result.success()
            // Android gives it ten minutes.
            val new = Tenant.fetchInBackground(Background.directory(context), key, atMost = 9.minutes)
            val changes = new.databases.sumOf { it.changes.toLong() }
            Background.note(context, if (changes == 0L) "nothing new" else "$changes new")
            Result.success()
        } catch (e: CancellationException) {
            throw e
        } catch (e: MindooException) {
            Background.note(context, e.message ?: "failed")
            // Too old, or this device was removed. Only opening the app helps.
            if (e.kind == ErrorKind.NotMember) Background.forget(context)
            Result.retry()
        }
    }
}
