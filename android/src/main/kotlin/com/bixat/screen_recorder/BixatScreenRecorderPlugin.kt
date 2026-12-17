package com.bixat.screen_recorder

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import io.flutter.embedding.engine.plugins.FlutterPlugin
import io.flutter.embedding.engine.plugins.activity.ActivityAware
import io.flutter.embedding.engine.plugins.activity.ActivityPluginBinding
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import io.flutter.plugin.common.MethodChannel.MethodCallHandler
import io.flutter.plugin.common.MethodChannel.Result
import io.flutter.plugin.common.PluginRegistry

class BixatScreenRecorderPlugin :
    FlutterPlugin,
    MethodCallHandler,
    ActivityAware,
    PluginRegistry.ActivityResultListener,
    PluginRegistry.RequestPermissionsResultListener {

    companion object {
        private const val REQ_CAPTURE = 0xB1C5
        private const val REQ_MIC = 0xB1C6
    }

    private lateinit var channel: MethodChannel
    private lateinit var context: Context
    private var activityBinding: ActivityPluginBinding? = null
    private val main = Handler(Looper.getMainLooper())

    /** `start` waiting for the consent dialog (or the mic prompt before it). */
    private var pendingStart: Result? = null
    private var pendingOptions: RecordOptions? = null

    /** `requestPermission` waiting for the mic prompt. */
    private var pendingPermission: Result? = null

    // region FlutterPlugin / ActivityAware

    override fun onAttachedToEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        context = binding.applicationContext
        channel = MethodChannel(binding.binaryMessenger, "bixat_screen_recorder")
        channel.setMethodCallHandler(this)
    }

    override fun onDetachedFromEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        channel.setMethodCallHandler(null)
    }

    override fun onAttachedToActivity(binding: ActivityPluginBinding) {
        activityBinding = binding
        binding.addActivityResultListener(this)
        binding.addRequestPermissionsResultListener(this)
    }

    override fun onDetachedFromActivity() {
        activityBinding?.removeActivityResultListener(this)
        activityBinding?.removeRequestPermissionsResultListener(this)
        activityBinding = null
    }

    override fun onDetachedFromActivityForConfigChanges() = onDetachedFromActivity()

    override fun onReattachedToActivityForConfigChanges(binding: ActivityPluginBinding) =
        onAttachedToActivity(binding)

    // endregion

    override fun onMethodCall(call: MethodCall, result: Result) {
        when (call.method) {
            "isSupported" -> result.success(true)
            "hasPermission" -> result.success(micGranted())
            // AudioPlaybackCapture (system audio) needs Android 10.
            "supportedAudioSources" -> result.success(
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    listOf("none", "microphone", "system", "both")
                } else {
                    listOf("none", "microphone")
                }
            )
            "getDisplays" -> result.success(emptyList<Any>())
            "requestPermission" -> requestPermission(result)
            "start" -> start(call, result)
            "pause", "resume" ->
                if (ScreenRecordService.setPaused(call.method == "pause")) {
                    result.success(null)
                } else {
                    result.error("not_recording", ScreenRecordService.NOT_RECORDING, null)
                }
            "stop" -> stop(result)
            else -> result.notImplemented()
        }
    }

    private fun micGranted() =
        context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED

    private fun micDeclared(): Boolean = try {
        val info = context.packageManager.getPackageInfo(
            context.packageName, PackageManager.GET_PERMISSIONS
        )
        info.requestedPermissions?.contains(Manifest.permission.RECORD_AUDIO) == true
    } catch (_: Exception) {
        false
    }

    private fun requestPermission(result: Result) {
        if (micGranted()) return result.success(true)
        val activity = activityBinding?.activity
            ?: return result.error("failed", "No foreground activity", null)
        if (!micDeclared()) return result.success(false)
        pendingPermission = result
        activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQ_MIC)
    }

    private fun start(call: MethodCall, result: Result) {
        if (ScreenRecordService.isRecording || pendingStart != null) {
            return result.error("already_recording", "A recording is already in progress", null)
        }
        val activity = activityBinding?.activity
            ?: return result.error("failed", "No foreground activity", null)

        val options = RecordOptions(
            fps = (call.argument<Int>("fps") ?: 30).coerceIn(1, 120),
            maxResolution = call.argument<Int>("maxResolution"),
            bitrateKbps = call.argument<Int>("bitrateKbps"),
            microphone = call.argument<String>("audio") in setOf("microphone", "both"),
            systemAudio = call.argument<String>("audio") in setOf("system", "both"),
            outputPath = call.argument<String>("outputPath"),
        )
        pendingStart = result
        pendingOptions = options

        // Both the mic and AudioPlaybackCapture require RECORD_AUDIO.
        if ((options.microphone || options.systemAudio) && !micGranted()) {
            if (!micDeclared()) {
                failStart(
                    "permission_denied",
                    "Recording audio needs <uses-permission android:name=\"android.permission.RECORD_AUDIO\"/> in the app manifest",
                )
                return
            }
            activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQ_MIC)
            return
        }
        launchConsent(activity)
    }

    private fun launchConsent(activity: Activity) {
        val mgr = context.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        activity.startActivityForResult(mgr.createScreenCaptureIntent(), REQ_CAPTURE)
    }

    private fun failStart(code: String, message: String) {
        val r = pendingStart
        pendingStart = null
        pendingOptions = null
        r?.error(code, message, null)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ): Boolean {
        if (requestCode != REQ_MIC) return false
        val granted = grantResults.isNotEmpty() &&
            grantResults[0] == PackageManager.PERMISSION_GRANTED

        pendingPermission?.success(granted)
        pendingPermission = null

        if (pendingStart != null) {
            val activity = activityBinding?.activity
            when {
                !granted -> failStart("permission_denied", "Microphone permission denied")
                activity == null -> failStart("failed", "No foreground activity")
                else -> launchConsent(activity)
            }
        }
        return true
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean {
        if (requestCode != REQ_CAPTURE) return false
        val result = pendingStart ?: return true
        val options = pendingOptions ?: return true
        pendingStart = null
        pendingOptions = null

        if (resultCode != Activity.RESULT_OK || data == null) {
            result.error("cancelled", "User declined screen capture", null)
            return true
        }
        ScreenRecordService.start(context, resultCode, data, options) { error ->
            main.post {
                if (error == null) result.success(null)
                else result.error("failed", error.message ?: error.toString(), null)
            }
        }
        return true
    }

    private fun stop(result: Result) {
        ScreenRecordService.stop { info, error ->
            main.post {
                when {
                    info != null -> result.success(info)
                    error is IllegalStateException && !ScreenRecordService.isRecording &&
                        error.message == ScreenRecordService.NOT_RECORDING ->
                        result.error("not_recording", error.message, null)
                    else -> result.error("failed", error?.message ?: "Unknown error", null)
                }
            }
        }
    }
}

data class RecordOptions(
    val fps: Int,
    val maxResolution: Int?,
    val bitrateKbps: Int?,
    val microphone: Boolean,
    val systemAudio: Boolean,
    val outputPath: String?,
) : java.io.Serializable
