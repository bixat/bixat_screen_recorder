import AVFoundation
import Foundation

// Kept identical to the copy in ios/…/BixatScreenRecorderPlugin.swift.
/// Rewrites an MP4 so that all its audio tracks become one mixed AAC track.
/// Video is copied without re-encoding.
enum AudioMixer {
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
