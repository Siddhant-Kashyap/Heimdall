package io.github.siddhantkashyap.glide

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
import android.net.Uri
import android.os.BatteryManager
import android.provider.AlarmClock
import android.provider.ContactsContract.CommonDataKinds.Email
import android.provider.ContactsContract.CommonDataKinds.Phone
import android.provider.Settings
import android.view.KeyEvent
import org.json.JSONObject
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale
import uniffi.glide_mobile.PhoneTools
import uniffi.glide_mobile.ToolReply

/** Carries out the AI's tool calls with public Android intents. Runs on a background thread. */
class PhoneActions(private val ctx: Context) : PhoneTools {

    private class Refused(message: String) : Exception(message)

    override fun run(name: String, argsJson: String): ToolReply = try {
        ToolReply(act(name, JSONObject(argsJson)), false)
    } catch (e: Refused) {
        ToolReply(e.message!!, true)
    } catch (_: ActivityNotFoundException) {
        ToolReply("No app on this phone can do that.", true)
    } catch (e: Exception) {
        ToolReply("That did not work: ${e.javaClass.simpleName}", true)
    }

    private fun act(name: String, a: JSONObject): String = when (name) {
        "open_app" -> openApp(a.getString("name"))
        "open_url" -> {
            val uri = Uri.parse(a.getString("url").trim())
            // Only web pages: other schemes can start arbitrary things in other apps.
            if (uri.scheme?.lowercase() !in setOf("http", "https")) throw Refused("Only http and https addresses can be opened.")
            open(Intent(Intent.ACTION_VIEW, uri))
            "Opened ${uri.host}."
        }
        "navigate" -> {
            val to = a.getString("destination")
            open(Intent(Intent.ACTION_VIEW, Uri.parse("google.navigation:q=" + Uri.encode(to))), Intent(Intent.ACTION_VIEW, Uri.parse("geo:0,0?q=" + Uri.encode(to))))
            "Opened directions to $to."
        }
        "set_alarm" -> {
            val h = a.getInt("hour"); val m = a.getInt("minute")
            if (h !in 0..23 || m !in 0..59) throw Refused("That is not a valid time.")
            open(Intent(AlarmClock.ACTION_SET_ALARM).putExtra(AlarmClock.EXTRA_HOUR, h).putExtra(AlarmClock.EXTRA_MINUTES, m)
                .putExtra(AlarmClock.EXTRA_MESSAGE, a.optString("label")).putExtra(AlarmClock.EXTRA_SKIP_UI, true))
            "Asked the clock app for an alarm at %02d:%02d.".format(Locale.ROOT, h, m)
        }
        "set_timer" -> {
            val s = a.getInt("seconds")
            if (s !in 1..86_400) throw Refused("Timers can run from 1 second to 24 hours.")
            open(Intent(AlarmClock.ACTION_SET_TIMER).putExtra(AlarmClock.EXTRA_LENGTH, s)
                .putExtra(AlarmClock.EXTRA_MESSAGE, a.optString("label")).putExtra(AlarmClock.EXTRA_SKIP_UI, true))
            "Asked the clock app for a $s second timer."
        }
        "media" -> media(a.getString("action"))
        "find_contact" -> findContact(a.getString("name"))
        "dial" -> { open(Intent(Intent.ACTION_DIAL, Uri.fromParts("tel", a.getString("number"), null))); "The dialer is open with the number. The user must press Call." }
        "draft_sms" -> {
            open(Intent(Intent.ACTION_SENDTO, Uri.fromParts("smsto", a.getString("number"), null)).putExtra("sms_body", a.getString("text")))
            "The message is written but not sent. The user must press Send."
        }
        "draft_email" -> {
            open(Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:" + Uri.encode(a.optString("to")) +
                "?subject=" + Uri.encode(a.getString("subject")) + "&body=" + Uri.encode(a.getString("body")))))
            "The email is written but not sent. The user must press Send."
        }
        "share_text" -> {
            open(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, a.getString("text")), null))
            "The share menu is open. The user picks where to send it."
        }
        "open_settings" -> {
            open(Intent(when (a.getString("page")) {
                "wifi" -> Settings.ACTION_WIFI_SETTINGS
                "bluetooth" -> Settings.ACTION_BLUETOOTH_SETTINGS
                "display" -> Settings.ACTION_DISPLAY_SETTINGS
                "sound" -> Settings.ACTION_SOUND_SETTINGS
                "battery" -> Intent.ACTION_POWER_USAGE_SUMMARY
                "location" -> Settings.ACTION_LOCATION_SOURCE_SETTINGS
                "apps" -> Settings.ACTION_APPLICATION_SETTINGS
                "notifications" -> Settings.ACTION_ALL_APPS_NOTIFICATION_SETTINGS
                else -> Settings.ACTION_SETTINGS
            }), Intent(Settings.ACTION_SETTINGS))
            "Settings are open."
        }
        "phone_status" -> {
            val battery = ctx.getSystemService(BatteryManager::class.java)
            val now = ZonedDateTime.now().format(DateTimeFormatter.ofPattern("EEEE d MMMM yyyy, HH:mm (VV)", Locale.ENGLISH))
            "$now. Battery ${battery.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)}%${if (battery.isCharging) ", charging" else ""}."
        }
        else -> throw Refused("There is no tool called $name.")
    }

    /** Starts the first intent that some app can handle. */
    private fun open(vararg options: Intent) {
        for ((i, intent) in options.withIndex()) {
            try {
                ctx.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                return
            } catch (e: ActivityNotFoundException) {
                if (i == options.lastIndex) throw e
            }
        }
    }

    private fun openApp(spoken: String): String {
        val pm = ctx.packageManager
        val apps = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
            .filter { it.activityInfo.packageName != ctx.packageName }
        val labels = apps.map { it.loadLabel(pm).toString() }
        val i = matchApp(labels, spoken)
        if (i < 0) throw Refused("No installed app matches \"$spoken\".")
        val launch = pm.getLaunchIntentForPackage(apps[i].activityInfo.packageName) ?: throw Refused("${labels[i]} can't be opened.")
        open(launch)
        return "Opened ${labels[i]}."
    }

    private fun media(action: String): String {
        val audio = ctx.getSystemService(AudioManager::class.java)
        fun key(code: Int) {
            audio.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            audio.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        fun volume(dir: Int) = audio.adjustStreamVolume(AudioManager.STREAM_MUSIC, dir, AudioManager.FLAG_SHOW_UI)
        when (action) {
            "play" -> key(KeyEvent.KEYCODE_MEDIA_PLAY)
            "pause" -> key(KeyEvent.KEYCODE_MEDIA_PAUSE)
            "next" -> key(KeyEvent.KEYCODE_MEDIA_NEXT)
            "previous" -> key(KeyEvent.KEYCODE_MEDIA_PREVIOUS)
            "volume_up" -> repeat(2) { volume(AudioManager.ADJUST_RAISE) }
            "volume_down" -> repeat(2) { volume(AudioManager.ADJUST_LOWER) }
            "mute" -> volume(AudioManager.ADJUST_MUTE)
            "unmute" -> volume(AudioManager.ADJUST_UNMUTE)
            else -> throw Refused("Unknown media action.")
        }
        return "Done."
    }

    private fun findContact(name: String): String {
        if (ctx.checkSelfPermission(Manifest.permission.READ_CONTACTS) != PackageManager.PERMISSION_GRANTED)
            throw Refused("Glide is not allowed to see contacts. The user can allow it in the Glide app.")
        val found = linkedSetOf<String>()
        for ((filter, what) in listOf(Phone.CONTENT_FILTER_URI to Phone.NUMBER, Email.CONTENT_FILTER_URI to Email.ADDRESS)) {
            ctx.contentResolver.query(Uri.withAppendedPath(filter, Uri.encode(name)), arrayOf(Phone.DISPLAY_NAME, what), null, null, null)?.use {
                while (it.moveToNext() && found.size < 10) found += "${it.getString(0)}: ${it.getString(1)}"
            }
        }
        return if (found.isEmpty()) "No contact matches \"$name\"." else found.joinToString("\n")
    }
}
