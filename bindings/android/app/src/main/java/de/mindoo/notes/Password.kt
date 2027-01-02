package de.mindoo.notes

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties.*
import android.util.Base64
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Protects the keys of the database. Random. */
object Password {
    private val saved = Secret("password")

    @Synchronized
    fun get(context: Context): String = saved.read(context)
        ?: Base64.encodeToString(ByteArray(32).also(SecureRandom()::nextBytes), Base64.NO_WRAP).also { saved.write(context, it) }
}

/** A text that is saved encrypted, with a key that never leaves the keystore. */
class Secret(private val name: String) {
    private fun prefs(context: Context) = context.getSharedPreferences(KEY, Context.MODE_PRIVATE)
    private fun cipher() = Cipher.getInstance("AES/GCM/NoPadding")

    fun read(context: Context): String? = prefs(context).getString(name, null)?.let { saved ->
        val bytes = Base64.decode(saved, Base64.NO_WRAP)
        val cipher = cipher().apply { init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, 12)) }
        String(cipher.doFinal(bytes, 12, bytes.size - 12))
    }
    fun write(context: Context, text: String) {
        val cipher = cipher().apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.iv + cipher.doFinal(text.toByteArray())
        check(prefs(context).edit().putString(name, Base64.encodeToString(sealed, Base64.NO_WRAP)).commit()) { "The $name cannot be saved" }
    }
    fun delete(context: Context) = prefs(context).edit().remove(name).apply()

    private companion object {
        const val KEY = "mindoodb"

        @Synchronized
        fun key(): SecretKey {
            val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            (store.getKey(KEY, null) as SecretKey?)?.let { return it }
            val spec = KeyGenParameterSpec.Builder(KEY, PURPOSE_ENCRYPT or PURPOSE_DECRYPT)
                .setBlockModes(BLOCK_MODE_GCM).setEncryptionPaddings(ENCRYPTION_PADDING_NONE).setKeySize(256).build()
            return KeyGenerator.getInstance(KEY_ALGORITHM_AES, "AndroidKeyStore").apply { init(spec) }.generateKey()
        }
    }
}
