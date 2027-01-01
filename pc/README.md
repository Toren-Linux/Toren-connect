# Toren Connect for Linux

Connects your phone to a Linux desktop. Made for [Toren Linux](https://github.com/mohitjoer/Toren-Linux); the service itself works on any Linux.

It goes with the [Toren Connect app](../android), and also works with the KDE Connect app, because it speaks the same [protocol](https://kdeconnect.kde.org). It needs no KDE packages, no account and no cloud.

**Early version.** Over Wi-Fi or Bluetooth it can:

- show the phone's battery and signal, and warn when the battery is low
- show the phone's notifications, press their buttons, and dismiss them on both
- send files, links and text each way
- share the clipboard, if you turn that on
- make the phone ring, to find it
- let the phone control the music and the volume here, and the other way round
- show who calls, mute the ringer, and pause the music during the call
- answer messages from the notification, if the desktop has a field for that
- turn the pages of a slideshow from the phone, if you turn that on (Hyprland only)
- be one more screen for a phone or tablet that you allow, and be touched there if you allow that too (Hyprland and `wf-recorder` only)

    toren-connect daemon                run the service
    toren-connect list [--json]         the devices, and the phone's battery
    toren-connect app [--json]          make an Android app for this computer only, and serve it
    toren-connect qr                    pair an iPhone by scanning a code
    toren-connect pair [DEVICE]         say yes to a phone that asks (with TOREN_CONNECT_CODES=1)
    toren-connect unpair [DEVICE]       forget a device
    toren-connect forget                forget every device and every app that was made
    toren-connect send [--to DEVICE] FILE|LINK...
    toren-connect text [--to DEVICE] TEXT   put text on the phone's clipboard
    toren-connect ring [DEVICE]         make the phone ring, to find it
    toren-connect ping [DEVICE]         test the connection
    toren-connect allow notifications|clipboard|media|calls|slides|screen|touch on|off [DEVICE]
    toren-connect --version

Files from the phone go to your Downloads folder. The clipboard needs `wl-clipboard` and a Wayland desktop; the volume needs `pactl`. Android lets an app read the clipboard only when you ask for it, so from phone to computer you tap "Send clipboard" in the app.

## Connecting

**Wi-Fi:** put both devices on the same network and open the app. The firewall must let in TCP and UDP ports 1714 to 1764; on Toren: `sudo toren firewall allow kdeconnect`.

**Our Android app:** run `toren-connect app` and scan the code with the phone's camera on a network you trust. It uses Wi-Fi when both are on the same network, and Bluetooth when they are not. The phone does not have to be paired in the Bluetooth settings.

**Our iPhone app:** run `toren-connect qr` and scan the code with the phone's camera. It works once, for 10 minutes.

**Bluetooth with the KDE Connect app:** run the service with `TOREN_CONNECT_CODES=1`, pair the phone in the computer's Bluetooth settings, turn on Bluetooth in the app's settings (it is marked beta there), then run `toren-connect pair`.

## Safety

- Devices that are not paired are turned away, except while you are adding one on the computer. With `toren-connect app`, both screens show the same code and you accept at the computer. KDE's app pairs by comparing codes and is turned away unless the service runs with `TOREN_CONNECT_CODES=1`.
- Over Wi-Fi everything is encrypted, and a paired device must prove it has the same key every time.
- Our app proves its key over Bluetooth too. The KDE Connect app only shows one there. So that app is trusted only when it comes from the Bluetooth address it was paired from, over a bonded connection.
- A paired phone can open web links and control music here. It cannot type or run commands, and clicks only on a second screen that you let it touch. The only keys it can press are Page Down and Page Up, once you turn the slideshow remote on.
- Clipboard sharing is off until you turn it on, and text that a password manager marks as secret is not sent.
- The service runs as you, never as root. Its key is in `~/.local/share/toren-connect` (`$XDG_DATA_HOME`), readable only by you.

## Building

    cargo build --release
    cargo test

`tests/kdeconnect.sh BINARY` tests it against the real KDE Connect, in Docker.

## License

MIT. Written from how the protocol works, without code from KDE Connect.
