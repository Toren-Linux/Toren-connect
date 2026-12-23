# Toren Connect

Connects your phone to a Linux desktop. Made for [Toren Linux](https://github.com/mohitjoer/Toren-Linux), and works on any Linux.

| Folder | What it is | License |
|---|---|---|
| [`pc/`](pc) | The service on the computer, in Rust | MIT |
| [`android/`](android) | The Android app, based on KDE Connect for Android | GPL-2.0 or GPL-3.0 |
| [`ios/`](ios) | The iPhone app, based on KDE Connect for iOS | GPL-3.0 |

The three talk to each other in the protocol of [KDE Connect](https://kdeconnect.kde.org), so each also works with KDE's own apps. There is no account and no cloud.

The parts are separate programs. The service shares no code with the apps, and each folder has its own license file.

**Early version.** The service works with the KDE Connect app from the store. Our own apps are being made.

Toren Connect is not made by KDE. The apps build on the work of the KDE Connect developers, whose names are kept in the source files.
