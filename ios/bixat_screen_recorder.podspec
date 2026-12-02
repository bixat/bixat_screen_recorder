Pod::Spec.new do |s|
  s.name             = 'bixat_screen_recorder'
  s.version          = '0.0.1'
  s.summary          = 'Cross-platform screen recording for Flutter.'
  s.description      = <<-DESC
In-app screen recording on iOS using ReplayKit + AVAssetWriter (MP4/H.264).
                       DESC
  s.homepage         = 'https://github.com/bixat/bixat_screen_recorder'
  s.license          = { :file => '../LICENSE' }
  s.author           = { 'Bixat' => 'dev@bixat.dev' }
  s.source           = { :path => '.' }
  s.source_files     = 'bixat_screen_recorder/Sources/bixat_screen_recorder/**/*.swift'
  s.dependency 'Flutter'
  s.platform         = :ios, '13.0'
  s.frameworks       = 'ReplayKit', 'AVFoundation'

  s.pod_target_xcconfig = { 'DEFINES_MODULE' => 'YES', 'EXCLUDED_ARCHS[sdk=iphonesimulator*]' => 'i386' }
  s.swift_version = '5.0'
end
