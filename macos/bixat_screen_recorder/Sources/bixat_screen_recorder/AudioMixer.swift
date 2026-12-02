import AVFoundation
import Foundation

// Kept identical to the copy in ios/…/BixatScreenRecorderPlugin.swift.
/// Finishing steps for a recording: MP4 conversion and audio mixing.
/// `mixAudioTracks` rewrites a movie so that all its audio tracks become one
/// mixed AAC track; video is copied without re-encoding.
enum AudioMixer {
    /// Turns the fragmented QuickTime recording at [url] into a regular MP4
    /// in place: a passthrough copy (no re-encode) with the index up front,
    /// or, with [mixAudio], the audio-mixing rewrite. On failure [url] still
    /// holds the original recording, which plays everywhere AVFoundation does.
    static func finalizeRecording(
        at url: URL, mixAudio: Bool, completion: @escaping (Error?) -> Void
    ) {
        let fm = FileManager.default
        // Same folder, so the final swap is a rename on one volume.
        let tmp = url.deletingLastPathComponent().appendingPathComponent(
            ".bixat_final_\(UUID().uuidString).mp4")
        let done: (Error?) -> Void = { error in
            if let error = error {
                try? fm.removeItem(at: tmp)
                return completion(error)
            }
            do {
                _ = try fm.replaceItemAt(url, withItemAt: tmp)
                completion(nil)
            } catch {
                try? fm.removeItem(at: tmp)
                completion(error)
            }
        }
        if mixAudio { return mixAudioTracks(from: url, to: tmp, completion: done) }
        guard let export = AVAssetExportSession(
            asset: AVURLAsset(url: url), presetName: AVAssetExportPresetPassthrough)
        else {
            return done(NSError(
                domain: "bixat_screen_recorder", code: 2,
                userInfo: [NSLocalizedDescriptionKey: "Cannot create export session"]))
        }
        export.outputURL = tmp
        export.outputFileType = .mp4
        export.shouldOptimizeForNetworkUse = true
        export.exportAsynchronously {
            done(export.status == .completed ? nil : export.error ?? NSError(
                domain: "bixat_screen_recorder", code: 3,
                userInfo: [NSLocalizedDescriptionKey: "Export \(export.status.rawValue)"]))
        }
    }

    static func mixAudioTracks(
        from src: URL, to dst: URL, completion: @escaping (Error?) -> Void
    ) {
        let asset = AVURLAsset(url: src)
        guard let videoTrack = asset.tracks(withMediaType: .video).first else {
            return completion(NSError(
                domain: "bixat_screen_recorder", code: 1,
                userInfo: [NSLocalizedDescriptionKey: "No video track"]))
        }
        // Skip a source that never produced samples (e.g. mic muted at start).
        let audioTracks = asset.tracks(withMediaType: .audio).filter {
            $0.timeRange.duration.seconds > 0
        }

        let reader: AVAssetReader
        let writer: AVAssetWriter
        do {
            try? FileManager.default.removeItem(at: dst)
            reader = try AVAssetReader(asset: asset)
            writer = try AVAssetWriter(outputURL: dst, fileType: .mp4)
            writer.shouldOptimizeForNetworkUse = true
        } catch {
            return completion(error)
        }

        let videoOut = AVAssetReaderTrackOutput(track: videoTrack, outputSettings: nil)
        reader.add(videoOut)
        let videoIn = AVAssetWriterInput(
            mediaType: .video, outputSettings: nil,
            sourceFormatHint: (videoTrack.formatDescriptions.first as! CMFormatDescription))
        videoIn.transform = videoTrack.preferredTransform
        writer.add(videoIn)

        var pumps: [(AVAssetWriterInput, AVAssetReaderOutput)] = [(videoIn, videoOut)]
        if !audioTracks.isEmpty {
            let audioOut = AVAssetReaderAudioMixOutput(audioTracks: audioTracks, audioSettings: [
                AVFormatIDKey: kAudioFormatLinearPCM,
                AVSampleRateKey: 44_100,
                AVNumberOfChannelsKey: 2,
                AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false,
                AVLinearPCMIsBigEndianKey: false,
                AVLinearPCMIsNonInterleaved: false,
            ])
            reader.add(audioOut)
            let audioIn = AVAssetWriterInput(mediaType: .audio, outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVNumberOfChannelsKey: 2,
                AVSampleRateKey: 44_100,
                AVEncoderBitRateKey: 128_000,
            ])
            writer.add(audioIn)
            pumps.append((audioIn, audioOut))
        }

        guard reader.startReading(), writer.startWriting() else {
            return completion(reader.error ?? writer.error)
        }
        writer.startSession(atSourceTime: .zero)

        let group = DispatchGroup()
        for (index, (input, output)) in pumps.enumerated() {
            group.enter()
            var done = false
            let q = DispatchQueue(label: "bixat.screen_recorder.mix.\(index)")
            input.requestMediaDataWhenReady(on: q) {
                while input.isReadyForMoreMediaData && !done {
                    if let sample = output.copyNextSampleBuffer(), input.append(sample) {
                        continue
                    }
                    done = true
                    input.markAsFinished()
                    group.leave()
                }
            }
        }
        group.notify(queue: .global()) {
            if reader.status == .failed {
                writer.cancelWriting()
                return completion(reader.error)
            }
            writer.finishWriting {
                completion(writer.status == .completed ? nil : writer.error)
            }
        }
    }
}
