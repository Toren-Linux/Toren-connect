# Toren Connect for Android

Android 10 or newer. Written in Kotlin; everything about devices, keys and files is the Rust engine in [`../phone`](../phone).

    ./engine.sh            the engine; needs Rust and the Android NDK
    ./gradlew assembleDebug

To give phones a new version, raise `appVersion` in `build.gradle.kts`. Computers get it with their next update and offer it to their phones.

`emulator.sh APP.apk NEWER.apk TOREN-CONNECT` runs the app in an emulator against the real service, and takes pictures of the screens.

Test builds are signed with `test.keystore`, which is public on purpose: anyone can sign with it. Releases need a key of their own.

MIT license.
