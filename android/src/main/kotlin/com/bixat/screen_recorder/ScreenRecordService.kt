package com.bixat.screen_recorder

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.Display
import java.io.File

/**
 * Foreground service that owns the MediaProjection. Android 10+ requires a
 * `mediaProjection` foreground service for screen capture, and Android 14+
 * requires it to be running before `getMediaProjection` is called.
 */
class ScreenRecordService : Service() {

    companion object {
        const val NOT_RECORDING = "No recording in progress"
        private const val EXTRA_CODE = "code"
        private const val EXTRA_DATA = "data"
        private const val EXTRA_OPTIONS = "options"
        private const val CHANNEL_ID = "bixat_screen_recorder"
        private const val NOTIFICATION_ID = 0xB1C5

        @Volatile
        var isRecording = false
            private set

        private var instance: ScreenRecordService? = null
        private var startCallback: ((Throwable?) -> Unit)? = null

        /** Result of a recording the system ended (e.g. "Stop sharing" in the status bar). */
        private var finishedResult: Map<String, Any>? = null

        fun start(
            context: Context,
            resultCode: Int,
            data: Intent,
            options: RecordOptions,
            callback: (Throwable?) -> Unit,
        ) {
            startCallback = callback
            finishedResult = null
            val intent = Intent(context, ScreenRecordService::class.java)
                .putExtra(EXTRA_CODE, resultCode)
                .putExtra(EXTRA_DATA, data)
                .putExtra(EXTRA_OPTIONS, options)
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            } catch (e: Exception) {
                startCallback = null
                callback(e)
            }
        }

        /** Pauses ([paused]) or resumes the recording. False when none is running. */
        fun setPaused(paused: Boolean): Boolean {
            val svc = instance
            if (svc == null || !isRecording) return false
            svc.setPaused(paused)
            return true
        }

        fun stop(callback: (Map<String, Any>?, Throwable?) -> Unit) {
            val svc = instance
            if (svc == null || !isRecording) {
                val done = finishedResult
                finishedResult = null
                if (done != null) callback(done, null)
                else callback(null, IllegalStateException(NOT_RECORDING))
                return
            }
            // Draining the encoders and finalizing the MP4 can take a moment.
            Thread {
                try {
                    callback(svc.finish(), null)
                } catch (e: Throwable) {
                    callback(null, e)
                }
            }.start()
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private var projection: MediaProjection? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var video: VideoEncoder? = null
    private var audio: AudioEncoder? = null
    private var muxer: SampleMuxer? = null
    private var outputPath = ""
    private var width = 0
    private var height = 0
    private var startedAt = 0L
    private var pauses = PauseClock()

    private val projectionCallback = object : MediaProjection.Callback() {
        override fun onStop() {
            // The user or system revoked capture: finalize so the file is playable.
            if (muxer != null) {
                Thread {
                    try {
                        finishedResult = finish()
                    } catch (_: Throwable) {
                    }
                }.start()
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val callback = startCallback
        startCallback = null
        if (intent == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        try {
            val options = readOptions(intent)
            goForeground(options.microphone)
            begin(intent, options)
            instance = this
            callback?.invoke(null)
        } catch (e: Throwable) {
            cleanup()
            callback?.invoke(e)
        }
        return START_NOT_STICKY
    }

    @Suppress("DEPRECATION")
    private fun readOptions(intent: Intent): RecordOptions =
        if (Build.VERSION.SDK_INT >= 33) {
            intent.getSerializableExtra(EXTRA_OPTIONS, RecordOptions::class.java)!!
        } else {
            intent.getSerializableExtra(EXTRA_OPTIONS) as RecordOptions
        }

    @Suppress("DEPRECATION")
    private fun readData(intent: Intent): Intent =
        if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableExtra(EXTRA_DATA, Intent::class.java)!!
        } else {
            intent.getParcelableExtra(EXTRA_DATA)!!
        }

    private fun goForeground(withMic: Boolean) {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Screen recording", NotificationManager.IMPORTANCE_LOW)
            )
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        val notification = builder
            .setContentTitle("Recording screen")
            .setSmallIcon(android.R.drawable.presence_video_online)
            .setOngoing(true)
            .build()

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            var type = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
            if (withMic && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            }
            startForeground(NOTIFICATION_ID, notification, type)
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun begin(intent: Intent, options: RecordOptions) {
        val mgr = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val projection = mgr.getMediaProjection(intent.getIntExtra(EXTRA_CODE, 0), readData(intent))
            ?: throw IllegalStateException("Could not obtain MediaProjection")
        this.projection = projection
        projection.registerCallback(projectionCallback, main)

        val metrics = DisplayMetrics()
        val dm = getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
        @Suppress("DEPRECATION")
        dm.getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(metrics)
        var w = metrics.widthPixels
        var h = metrics.heightPixels
        options.maxResolution?.let { max ->
            val short = minOf(w, h)
            if (max in 16 until short) {
                w = (w.toLong() * max / short).toInt()
                h = (h.toLong() * max / short).toInt()
            }
        }
        outputPath = options.outputPath
            ?: File(cacheDir, "bixat_recording_${System.currentTimeMillis()}.mp4").absolutePath
        File(outputPath).parentFile?.mkdirs()

        // Many hardware encoders require 16-aligned sizes; VideoEncoder may
        // shrink further if the device's encoder can't take the panel size.
        val video = VideoEncoder((w / 16) * 16, (h / 16) * 16, options.fps, options.bitrateKbps)
        this.video = video
        width = video.width
        height = video.height

        val pauses = PauseClock()
        this.pauses = pauses
        val audio = if (options.microphone || options.systemAudio) {
            AudioEncoder(projection, options.microphone, options.systemAudio, pauses)
        } else null
        this.audio = audio

        val muxer = SampleMuxer(outputPath, if (audio != null) 2 else 1, pauses)
        this.muxer = muxer

        video.start(muxer)
        virtualDisplay = projection.createVirtualDisplay(
            "bixat_screen_recorder",
            width,
            height,
            metrics.densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            video.inputSurface,
            null,
            null,
        )
        audio?.start(muxer)
        startedAt = SystemClock.elapsedRealtime()
        isRecording = true
    }

    /**
     * The muxer drops what is captured while paused; the video encoder also
     * stops encoding (and starts again with a key frame).
     */
    @Synchronized
    private fun setPaused(paused: Boolean) {
        if (paused) {
            if (pauses.pause()) video?.setSuspended(true)
        } else {
            if (pauses.resume()) video?.setSuspended(false)
        }
    }

    @Synchronized
    private fun finish(): Map<String, Any> {
        val muxer = this.muxer ?: throw IllegalStateException(NOT_RECORDING)
        this.muxer = null
        val duration = SystemClock.elapsedRealtime() - startedAt -
            pauses.pausedBefore(PauseClock.nowUs()) / 1000
        // Stopped while paused: let the encoder take frames again so it ends
        // like any recording; the muxer still drops them.
        if (pauses.isPaused) video?.setSuspended(false)
        val hasAudio = audio?.let { a -> a.stop(); a.samplesWritten > 0 } ?: false
        audio = null
        video?.stop()
        video = null
        val ok = try {
            muxer.finish()
        } catch (e: RuntimeException) {
            false
        }
        cleanup()
        if (!ok) {
            File(outputPath).delete()
            throw IllegalStateException("Recording failed: no video data was captured")
        }
        return mapOf(
            "path" to outputPath,
            "durationMs" to duration,
            "width" to width,
            "height" to height,
            "hasAudio" to hasAudio,
        )
    }

    private fun cleanup() {
        isRecording = false
        instance = null
        audio?.let { runCatching { it.stop() } }
        audio = null
        video?.let { runCatching { it.stop() } }
        video = null
        muxer?.let { runCatching { it.finish() } }
        muxer = null
        virtualDisplay?.release()
        virtualDisplay = null
        projection?.let {
            it.unregisterCallback(projectionCallback)
            it.stop()
        }
        projection = null
        main.post {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                stopForeground(STOP_FOREGROUND_REMOVE)
            } else {
                @Suppress("DEPRECATION")
                stopForeground(true)
            }
            stopSelf()
        }
    }

    override fun onDestroy() {
        if (muxer != null) {
            try {
                finishedResult = finish()
            } catch (_: Throwable) {
            }
        }
        super.onDestroy()
    }
}
