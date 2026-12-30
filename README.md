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
| Connect | with an app your computer makes | by scanning a QR code |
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
| Second screen of the computer, over Wi-Fi or a cable | yes, on Toren Linux | no |
| Touch that screen: click, scroll, drag | yes, when you allow it | no |
| Find the computer: it rings, also when muted, while it is awake | yes | no |
| Find the phone | yes | yes, while the app is open |

A phone or tablet can be one more screen of the computer: tap “Use as second screen” in the app and say yes on the computer. Tap to click, slide to scroll, hold for the right button, hold and move to drag; the computer asks before the first touch. It needs Hyprland and `wf-recorder`. The picture gets simpler by itself when the connection is slow. For the shortest delay use a USB cable with USB tethering on, or 5 GHz Wi-Fi.

A phone can never type or run commands on the computer. It can only click when you allow touch for a second screen, and only there. The slideshow remote can only press Page Down and Page Up, and is off until you turn it on.

## Safety

- Everything is encrypted (TLS), over Wi-Fi and over Bluetooth. There is no server and no account: phone and computer talk directly.
- Each device has a key of its own. Once paired, only that exact key gets in; a copied name, id or certificate does not.
- Every computer makes its own Android app (`toren-connect app`), signed with a key that only it has. Inside is the fingerprint of the computer's key and a secret that lets in one phone, once, within an hour. The app talks to no other computer.
- When that phone knocks, both screens show a code and the person at the computer says yes. So a copied app is of no use.
- Remove the phone on the computer and its app is worth nothing. Connecting again takes a new app. `toren-connect forget` does that for every phone; Toren Linux runs it when “Connect to phones” is switched off.
- A newer app comes from the computer too, over the encrypted connection. The phone says “Update ready”, takes only what the person asked for, and Android takes only what is signed with that computer's key. The phone stays paired.
- An iPhone app cannot be made like that. It scans a code on the computer instead, which works once, for 10 minutes.
- The app goes to the phone over your own network, for as long as its code is on the screen. That one download is not encrypted, so somebody on the same network could swap it: use a network you trust.
- Devices that are not paired are turned away, except for a few minutes while you are adding one on the computer.
- Incoming files are refused before writing if they would leave less than 1 GiB (or 5% of a smaller disk) free, and stopped and removed if free space drops that low while they arrive.
- A phone can never type or run commands, or click anywhere but on a second screen that you let it touch. The only keys are "next page" and "previous page", and they are off until you allow them.
- A second screen only shows, until you also allow touch, which has a switch of its own. Whoever holds the device can then click on that screen, and so start programs, but not reach your other screens or type. A second screen is off until you allow it on the computer, for each device, and one device can be it at a time. The pictures go over an encrypted connection between the two, never over Bluetooth, and are stored nowhere.
- KDE's app is turned away, unless the service runs with `TOREN_CONNECT_CODES=1`. It pairs by comparing a short code, which is weaker.

All of it is our own code under the [MIT license](LICENSE). It speaks the network protocol of [KDE Connect](https://kdeconnect.kde.org), so the service also works with KDE's apps. It contains no code from them, and is not made by KDE.
