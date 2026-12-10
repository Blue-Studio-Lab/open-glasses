# Open Glasses for iOS (v0.2, in progress)

Plan:
- SwiftUI app, iOS 17.2+ (the minimum for the glasses SDK).
- Glasses SDK added through Swift Package Manager from Meta's official repository. It is never copied into this repo.
- Stream at 504×896 (HEVC) and keep the compressed frames of the current GOP. The frame chosen by `og-core::frame` is decoded on demand with VideoToolbox.
- "Claude, …" wake phrase with on-device `SFSpeechRecognizer`. Answers are spoken sentence by sentence with `AVSpeechSynthesizer` through the glasses' speakers.
- API key stored in the Keychain. Requests go straight to the Claude API; there's no middle server.
- og-core is linked as an XCFramework generated with UniFFI.

Developer Mode on the glasses and the companion app are required while the toolkit is in preview.
