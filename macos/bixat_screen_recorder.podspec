Pod::Spec.new do |s|
  s.name             = 'bixat_screen_recorder'
  s.version          = '0.1.0'
  s.summary          = 'Cross-platform screen recording for Flutter.'
  s.description      = <<-DESC
macOS screen recording with ScreenCaptureKit + AVAssetWriter (hardware H.264 + AAC),
including system audio (macOS 13+) and microphone.
                       DESC
  s.homepage         = 'https://github.com/bixat/bixat_screen_recorder'
  s.license          = { :file => '../LICENSE' }
  s.author           = { 'Bixat' => 'dev@bixat.dev' }
  s.source           = { :path => '.' }
  s.source_files     = 'bixat_screen_recorder/Sources/bixat_screen_recorder/**/*.swift'
  s.dependency 'FlutterMacOS'
  s.platform         = :osx, '12.3'
  s.frameworks       = 'ScreenCaptureKit', 'AVFoundation', 'CoreMedia'
  s.pod_target_xcconfig = { 'DEFINES_MODULE' => 'YES' }
  s.swift_version    = '5.0'
end
