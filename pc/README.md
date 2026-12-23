# Toren Connect for Linux

Connects your phone to a Linux desktop. Made for [Toren Linux](https://github.com/mohitjoer/Toren-Linux); the service itself works on any Linux.

It speaks the protocol of [KDE Connect](https://kdeconnect.kde.org), so the phone uses the KDE Connect app. It needs no KDE packages, no account and no cloud.

**Early version.** Over Wi-Fi or Bluetooth it can:

- show the phone's battery and signal, and warn when the battery is low
- show the phone's notifications, press their buttons, and dismiss them on both
- send files, links and text each way
- share the clipboard, if you turn that on
- make the phone ring, to find it

    toren-connect daemon                run the service
    toren-connect list [--json]         the devices, and the phone's battery
    toren-connect pair [DEVICE]         pair a device, or answer one that asks
    toren-connect unpair [DEVICE]       forget a device
    toren-connect send [--to DEVICE] FILE|LINK...
    toren-connect text [--to DEVICE] TEXT   put text on the phone's clipboard
    toren-connect ring [DEVICE]         make the phone ring, to find it
    toren-connect ping [DEVICE]         test the connection
    toren-connect allow notifications|clipboard on|off [DEVICE]

Files from the phone go to your Downloads folder. The clipboard needs `wl-clipboard` and a Wayland desktop. Android lets an app read the clipboard only when you ask for it, so from phone to computer you tap "Send clipboard" in the app.

## Connecting

**Wi-Fi:** put both devices on the same network and open the app. The firewall must let in TCP and UDP ports 1714 to 1764; on Toren: `sudo toren firewall allow kdeconnect`.

**Bluetooth:** pair the phone in the computer's Bluetooth settings, turn on Bluetooth in the app's settings (it is marked beta there), then run `toren-connect pair`.

## Safety

- A device that is not paired can only ask to pair. Both screens show the same code; compare it before you accept.
- Over Wi-Fi everything is encrypted, and a paired device must prove it has the same key every time.
- Over Bluetooth the KDE Connect protocol shows a key without proving it. So a device is trusted there only when it comes from the Bluetooth address it was paired from, over a bonded connection.
- A paired phone can open web links here, but nothing else: it cannot type, click or run commands.
- Clipboard sharing is off until you turn it on, and text that a password manager marks as secret is not sent.
- The service runs as you, never as root. Its key is in `~/.local/share/toren-connect`, readable only by you.

## Building

    cargo build --release
    cargo test

`tests/kdeconnect.sh BINARY` tests it against the real KDE Connect, in Docker.

## License

MIT. Written from how the protocol works, without code from KDE Connect.
