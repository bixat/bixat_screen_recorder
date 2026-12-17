package com.bixat.screen_recorder

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.AudioAttributes
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import android.media.MediaRecorder
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Bundle
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * MediaMuxer that can be fed from several encoder threads. The muxer can only
 * start once every track's format is known, so samples that arrive earlier
 * are buffered.
 *
 * Pauses: samples from inside a pause are dropped and later ones move back by
 * the time paused (see [PauseClock]). After dropping video, the track waits
 * for a key frame, so no frame refers to one that is missing.
 */
internal class SampleMuxer(
    path: String,
    private val expectedTracks: Int,
    private val pauses: PauseClock,
) {
    private val muxer = MediaMuxer(path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
    private val pending = ArrayList<Triple<Int, ByteBuffer, MediaCodec.BufferInfo>>()
    private var added = 0
    private var started = false
    private var finished = false
    private val videoTracks = HashSet<Int>()
    private val waitingForKeyFrame = HashSet<Int>()

    @Synchronized
    fun addTrack(format: MediaFormat): Int {
        val track = muxer.addTrack(format)
        if (format.getString(MediaFormat.KEY_MIME)?.startsWith("video/") == true) {
            videoTracks.add(track)
        }
        if (++added == expectedTracks) {
            muxer.start()
            started = true
            for ((t, buf, info) in pending) muxer.writeSampleData(t, buf, info)
            pending.clear()
        }
        return track
    }

    @Synchronized
    fun write(track: Int, data: ByteBuffer, sample: MediaCodec.BufferInfo) {
        if (finished) return
        val pts = sample.presentationTimeUs
        if (pauses.isPausedAt(pts)) {
            if (track in videoTracks) waitingForKeyFrame.add(track)
            return
        }
        if (track in waitingForKeyFrame) {
            if (sample.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME == 0) return
            waitingForKeyFrame.remove(track)
        }
        val shift = pauses.pausedBefore(pts)
        val info = if (shift == 0L) sample else MediaCodec.BufferInfo().apply {
            set(sample.offset, sample.size, pts - shift, sample.flags)
        }
        if (started) {
            muxer.writeSampleData(track, data, info)
            return
        }
        if (pending.size > 600) return // a track never showed up; don't grow forever
        val copy = ByteBuffer.allocate(info.size)
        data.position(info.offset)
        data.limit(info.offset + info.size)
        copy.put(data)
        copy.flip()
        val i = MediaCodec.BufferInfo().apply { set(0, info.size, info.presentationTimeUs, info.flags) }
        pending.add(Triple(track, copy, i))
    }

    /** @return true if a playable file was written. */
    @Synchronized
    fun finish(): Boolean {
        finished = true
        val ok = started
        try {
            if (started) muxer.stop()
        } finally {
            muxer.release()
        }
        return ok
    }
}

/** Copies an encoder's output into the muxer. */
private fun drainEncoder(
    codec: MediaCodec,
    muxer: SampleMuxer,
    info: MediaCodec.BufferInfo,
    track: IntArray,
    timeoutUs: Long,
    onSample: () -> Unit = {},
): Boolean {
    while (true) {
        val index = codec.dequeueOutputBuffer(info, timeoutUs)
        when {
            index == MediaCodec.INFO_TRY_AGAIN_LATER -> return false
            index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> track[0] = muxer.addTrack(codec.outputFormat)
            index >= 0 -> {
                val buf = codec.getOutputBuffer(index)!!
                val config = info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                if (!config && info.size > 0 && track[0] >= 0) {
                    muxer.write(track[0], buf, info)
                    onSample()
                }
                codec.releaseOutputBuffer(index, false)
                if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) return true
            }
        }
    }
}

/** H.264 encoder fed by a Surface (the VirtualDisplay renders into it). */
internal class VideoEncoder(width: Int, height: Int, fps: Int, bitrateKbps: Int?) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    val width: Int
    val height: Int
    val inputSurface: Surface
    private var thread: Thread? = null

    init {
        // Shrink until the device's encoder accepts the size (some phones'
        // encoders top out below the native panel resolution).
        val caps = codec.codecInfo.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC).videoCapabilities
        var w = width
        var h = height
        while (!caps.isSizeSupported(w, h) && w > 160 && h > 160) {
            w = (w * 3 / 4) / 16 * 16
            h = (h * 3 / 4) / 16 * 16
        }
        this.width = w
        this.height = h
        val bitrate = bitrateKbps?.let { it * 1000 }
            ?: (w.toLong() * h * fps / 10).coerceIn(1_000_000, 20_000_000).toInt()
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            // The virtual display only produces frames when the screen changes;
            // repeat the last one so the video keeps time.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 1_000_000L / fps * 3)
        }
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            inputSurface = codec.createInputSurface()
        } catch (e: Exception) {
            codec.release()
            throw e
        }
    }

    /**
     * While suspended the encoder drops the frames it gets; on resuming it
     * makes the next frame a key frame.
     */
    fun setSuspended(suspended: Boolean) {
        try {
            codec.setParameters(Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_SUSPEND, if (suspended) 1 else 0)
                if (!suspended) putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            })
        } catch (_: IllegalStateException) {
            // stopping
        }
    }

    fun start(muxer: SampleMuxer) {
        codec.start()
        thread = Thread({
            val info = MediaCodec.BufferInfo()
            val track = intArrayOf(-1)
            try {
                while (!drainEncoder(codec, muxer, info, track, 10_000)) Unit
            } catch (_: IllegalStateException) {
                // codec released while draining
            }
        }, "bixat-video").also { it.start() }
    }

    fun stop() {
        try {
            codec.signalEndOfInputStream()
        } catch (_: IllegalStateException) {
        }
        thread?.join(3_000)
        try {
            codec.stop()
        } catch (_: IllegalStateException) {
        }
        codec.release()
        inputSurface.release()
    }
}

/**
 * Records the microphone and/or what other apps play (AudioPlaybackCapture,
 * Android 10+), mixes them into one stereo PCM stream and encodes AAC.
 */
@SuppressLint("MissingPermission") // RECORD_AUDIO is checked by the plugin before starting
internal class AudioEncoder(
    projection: MediaProjection,
    mic: Boolean,
    system: Boolean,
    private val pauses: PauseClock,
) {
    companion object {
        const val SAMPLE_RATE = 44_100
        private const val CHUNK = 1024 // frames per read (~23 ms)
        private const val CHUNK_US = CHUNK * 1_000_000L / SAMPLE_RATE
    }

    private val micRecord: AudioRecord?
    private val systemRecord: AudioRecord?
    private val codec: MediaCodec
    @Volatile private var stopping = false
    private var thread: Thread? = null

    @Volatile
    var samplesWritten = 0
        private set

    init {
        val records = ArrayList<AudioRecord>()
        try {
            micRecord = if (mic) {
                val min = AudioRecord.getMinBufferSize(
                    SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
                AudioRecord(
                    MediaRecorder.AudioSource.MIC, SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT, maxOf(min * 2, CHUNK * 2 * 4),
                ).also { records.add(it) }
            } else null

            systemRecord = if (system) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                    throw UnsupportedOperationException("System audio needs Android 10 or newer")
                }
                val config = AudioPlaybackCaptureConfiguration.Builder(projection)
                    .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                    .addMatchingUsage(AudioAttributes.USAGE_GAME)
                    .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                    .build()
                val min = AudioRecord.getMinBufferSize(
                    SAMPLE_RATE, AudioFormat.CHANNEL_IN_STEREO, AudioFormat.ENCODING_PCM_16BIT)
                AudioRecord.Builder()
                    .setAudioPlaybackCaptureConfig(config)
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(SAMPLE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                            .build()
                    )
                    .setBufferSizeInBytes(maxOf(min * 2, CHUNK * 4 * 4))
                    .build()
                    .also { records.add(it) }
            } else null

            for (r in records) {
                if (r.state != AudioRecord.STATE_INITIALIZED) {
                    throw IllegalStateException("Could not open audio input")
                }
            }

            val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, SAMPLE_RATE, 2).apply {
                setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
                setInteger(MediaFormat.KEY_BIT_RATE, 128_000)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, CHUNK * 4)
            }
            codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        } catch (e: Throwable) {
            records.forEach { it.release() }
            throw e
        }
    }

    fun start(muxer: SampleMuxer) {
        codec.start()
        micRecord?.startRecording()
        systemRecord?.startRecording()
        thread = Thread({ run(muxer) }, "bixat-audio").also { it.start() }
    }

    fun stop() {
        stopping = true
        // stop() also unblocks a pending read().
        micRecord?.let { runCatching { it.stop() } }
        systemRecord?.let { runCatching { it.stop() } }
        thread?.join(3_000)
        runCatching { codec.stop() }
        codec.release()
        micRecord?.release()
        systemRecord?.release()
    }

    private fun run(muxer: SampleMuxer) {
        val micBuf = ShortArray(CHUNK)
        val sysBuf = ShortArray(CHUNK * 2)
        val out = ShortArray(CHUNK * 2)
        val silence = ShortArray(CHUNK * 2)
        val info = MediaCodec.BufferInfo()
        val track = intArrayOf(-1)
        var frames = 0L
        var baseUs = -1L
        try {
            while (!stopping) {
                micRecord?.let { readFully(it, micBuf) }
                systemRecord?.let { readFully(it, sysBuf) }
                if (stopping) break

                val nowUs = System.nanoTime() / 1000
                if (baseUs < 0) baseUs = nowUs - CHUNK_US
                // If a source stalled (no data while nothing plays on some
                // devices), pad with silence so audio stays in sync with video.
                val lagUs = (nowUs - CHUNK_US) - (baseUs + frames * 1_000_000L / SAMPLE_RATE)
                if (lagUs > 200_000) {
                    repeat((lagUs / CHUNK_US).toInt()) {
                        val ptsUs = baseUs + frames * 1_000_000L / SAMPLE_RATE
                        if (!pauses.isPausedAt(ptsUs)) feed(silence, ptsUs, false, muxer, info, track)
                        frames += CHUNK
                    }
                } else if (lagUs < -100_000) {
                    // The source delivered a backlog after a stall we already
                    // padded: drop it rather than letting audio run ahead of video.
                    continue
                }
                // Paused: the clock goes on (so nothing is padded on resume)
                // but nothing is encoded.
                val chunkUs = baseUs + frames * 1_000_000L / SAMPLE_RATE
                if (pauses.isPausedAt(chunkUs)) {
                    frames += CHUNK
                    continue
                }

                for (i in 0 until CHUNK) {
                    val m = if (micRecord != null) micBuf[i].toInt() else 0
                    val l = if (systemRecord != null) sysBuf[2 * i].toInt() else 0
                    val r = if (systemRecord != null) sysBuf[2 * i + 1].toInt() else 0
                    out[2 * i] = (l + m).coerceIn(-32768, 32767).toShort()
                    out[2 * i + 1] = (r + m).coerceIn(-32768, 32767).toShort()
                }
                feed(out, chunkUs, false, muxer, info, track)
                frames += CHUNK
            }
            feed(silence, maxOf(baseUs, 0) + frames * 1_000_000L / SAMPLE_RATE, true, muxer, info, track)
            while (!drainEncoder(codec, muxer, info, track, 10_000) { samplesWritten++ }) Unit
        } catch (_: IllegalStateException) {
            // codec or record released while stopping
        }
    }

    private fun readFully(record: AudioRecord, buf: ShortArray) {
        var off = 0
        while (off < buf.size && !stopping) {
            val n = record.read(buf, off, buf.size - off)
            if (n <= 0) break
            off += n
        }
        if (off < buf.size) buf.fill(0, off, buf.size)
    }

    private fun feed(
        pcm: ShortArray, ptsUs: Long, eos: Boolean,
        muxer: SampleMuxer, info: MediaCodec.BufferInfo, track: IntArray,
    ) {
        while (true) {
            val index = codec.dequeueInputBuffer(10_000)
            if (index >= 0) {
                val buf = codec.getInputBuffer(index)!!
                buf.clear()
                val bytes = if (eos) 0 else pcm.size * 2
                if (!eos) buf.order(ByteOrder.nativeOrder()).asShortBuffer().put(pcm)
                codec.queueInputBuffer(
                    index, 0, bytes, ptsUs,
                    if (eos) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0,
                )
                break
            }
            drainEncoder(codec, muxer, info, track, 0) { samplesWritten++ }
        }
        if (!eos) drainEncoder(codec, muxer, info, track, 0) { samplesWritten++ }
    }
}
