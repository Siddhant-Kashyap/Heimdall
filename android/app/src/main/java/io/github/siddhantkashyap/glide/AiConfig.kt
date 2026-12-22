package io.github.siddhantkashyap.glide

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The laptop this phone is paired with. [secret] is this phone's own key. */
data class PairedLaptop(val secret: String, val id: String, val name: String)

enum class Provider(val label: String, val baseUrl: String, val model: String, val keyPage: String?) {
    Laptop("My laptop", "", "", null),
    Anthropic("Anthropic", "https://api.anthropic.com", "claude-haiku-5-5", "https://console.anthropic.com/settings/keys"),
    OpenAI("OpenAI", "https://api.openai.com/v1", "", "https://platform.openai.com/api-keys"),
    OpenRouter("OpenRouter", "https://openrouter.ai/api/v1", "", "https://openrouter.ai/keys"),
    Other("Other", "", "", null),
}

data class AiConfig(val provider: Provider, val baseUrl: String, val model: String, val key: String, val laptop: PairedLaptop? = null) {
    val ready get() = if (provider == Provider.Laptop) laptop != null else baseUrl.startsWith("http") && model.isNotBlank() && (key.isNotBlank() || provider == Provider.Other)
}

/** The AI settings. The key is encrypted with a key that never leaves the phone's Keystore. */
class AiStore(context: Context) {
    private val prefs = context.getSharedPreferences("ai", Context.MODE_PRIVATE)

    fun load(): AiConfig {
        val p = Provider.entries.find { it.name == prefs.getString("provider", null) } ?: Provider.Laptop
        return AiConfig(
            p,
            prefs.getString("baseUrl", null) ?: p.baseUrl,
            prefs.getString("model", null) ?: p.model,
            prefs.getString("key", null)?.let(::decrypt).orEmpty(),
            loadLaptop(),
        )
    }

    fun save(c: AiConfig) = prefs.edit()
        .putString("provider", c.provider.name)
        .putString("baseUrl", c.baseUrl.trim())
        .putString("model", c.model.trim())
        .putString("key", c.key.trim().takeIf { it.isNotEmpty() }?.let(::encrypt))
        .putString("laptop", c.laptop?.let { encrypt(listOf(it.secret, it.id, it.name).joinToString("\n")) })
        .apply()

    private fun loadLaptop() = prefs.getString("laptop", null)?.let(::decrypt)?.split("\n", limit = 3)
        ?.takeIf { it.size == 3 }?.let { PairedLaptop(it[0], it[1], it[2]) }

    private fun secret(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply { init(spec) }.generateKey()
    }

    private fun encrypt(s: String): String {
        val c = Cipher.getInstance(CIPHER).apply { init(Cipher.ENCRYPT_MODE, secret()) }
        return Base64.encodeToString(c.iv + c.doFinal(s.toByteArray()), Base64.NO_WRAP)
    }

    /** Null if the Keystore key is gone (for example after a restore): the user enters the key again. */
    private fun decrypt(s: String): String? = runCatching {
        val b = Base64.decode(s, Base64.NO_WRAP)
        val c = Cipher.getInstance(CIPHER).apply { init(Cipher.DECRYPT_MODE, secret(), GCMParameterSpec(128, b, 0, IV)) }
        String(c.doFinal(b, IV, b.size - IV))
    }.getOrNull()

    private companion object {
        const val ALIAS = "glide-ai"
        const val CIPHER = "AES/GCM/NoPadding"
        const val IV = 12
    }
}
