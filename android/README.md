# Toren Connect for Android

Connects your phone to a Linux desktop over Wi-Fi or Bluetooth. It works with the service in [`pc/`](../pc), and with KDE Connect.

## Based on KDE Connect

This app is [KDE Connect for Android](https://invent.kde.org/network/kdeconnect-android) with changes. The hard work is by its developers; their names are in the source files and on the About page. It is not made or supported by KDE, so please report problems [here](https://github.com/Toren-Linux/Toren-connect/issues), not to them.

What is different:

- its own name, icon and app ID, so both can be installed side by side
- taken out: browsing the phone's files, the touchpad, keyboard and drawing tablet, controlling the phone with the computer's mouse or keyboard, running commands, and contacts. The app no longer asks for access to all files, contacts, the microphone or the accessibility service

The package names in the source are still KDE's, to make it easy to take over their fixes.

## Building

    ./gradlew assembleDebug

GitHub builds a test version for every change; see [Actions](https://github.com/Toren-Linux/Toren-connect/actions/workflows/android.yml).

## License

GPL-2.0-only, GPL-3.0-only, or later versions approved by KDE e.V.; see [`LICENSES`](LICENSES). This differs from the service, which is MIT.
