# Toren Connect

Connects your phone to a Linux desktop. Made for [Toren Linux](https://github.com/mohitjoer/Toren-Linux), and works on any Linux. No account and no cloud.

| Folder | What it is |
|---|---|
| [`pc/`](pc) | The service on the computer, in Rust |
| [`phone/`](phone) | The same engine for the phone apps, in Rust |
| [`android/`](android) | The Android app, in Kotlin |
| [`ios/`](ios) | The iPhone app, in Swift |
| [`site/`](site) | The page that the QR code opens |

**Early version.** What it does:

| | Android | iPhone |
|---|---|---|
| Connect by scanning a QR code | yes | yes |
| Wi-Fi | yes | yes, while the app is open |
| Bluetooth, without any Wi-Fi | yes | no, Apple does not allow it |
| Files, links and text, both ways | yes | yes |
| Battery of both | yes | yes |
| Music and volume of the computer | yes | yes |
| Music and volume of the phone | yes | no |
| Notifications, with buttons and replies | yes | no |
| Calls: who it is, mute, pause the music | yes | no |
| Shared clipboard | yes | yes |
| Slideshow remote | yes | yes |
| Find the phone | yes | yes, while the app is open |

A phone can never type, click or run commands on the computer. The slideshow remote can only press Page Down and Page Up, and is off until you turn it on.

## Safety

- Everything is encrypted (TLS), over Wi-Fi and over Bluetooth. There is no server and no account: phone and computer talk directly.
- Each device has a key of its own. Once paired, only that exact key gets in; a copied name, id or certificate does not.
- The app pairs only by scanning the code on the computer. The code holds the fingerprint of the computer's key and a secret that works once, for 10 minutes.
- `toren-connect app` hands the Android app to a phone over your own network, for as long as its code is on the screen. That one download is not encrypted, so use a network you trust.
- Devices that are not paired are turned away, except for a few minutes while you are adding one on the computer.
- A phone can never type, click or run commands. The only keys are "next page" and "previous page", and they are off until you allow them.
- KDE's app pairs by comparing a short code instead. That is weaker while pairing, so do it on a network you trust.

All of it is our own code under the [MIT license](LICENSE). It speaks the network protocol of [KDE Connect](https://kdeconnect.kde.org), so the service also works with KDE's apps. It contains no code from them, and is not made by KDE.
