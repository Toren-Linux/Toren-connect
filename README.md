# Toren Connect

Connects your phone to a Linux desktop. Made for [Toren Linux](https://github.com/mohitjoer/Toren-Linux); the service itself works on any Linux.

It speaks the protocol of [KDE Connect](https://kdeconnect.kde.org), so the phone uses the KDE Connect app. It needs no KDE packages, no account and no cloud.

**Early version.** It pairs, shows the phone's battery, and sends one or more files each way, over Wi-Fi or Bluetooth.

    toren-connect daemon                run the service
    toren-connect list [--json]         the devices, and the phone's battery
    toren-connect pair [DEVICE]         pair a device, or answer one that asks
    toren-connect unpair [DEVICE]       forget a device
    toren-connect send [--to DEVICE] FILE...

Files from the phone go to your Downloads folder.

## Connecting

**Wi-Fi:** put both devices on the same network and open the app. The firewall must let in TCP and UDP ports 1714 to 1764; on Toren: `sudo toren firewall allow kdeconnect`.

**Bluetooth:** pair the phone in the computer's Bluetooth settings, turn on Bluetooth in the app's settings (it is marked beta there), then run `toren-connect pair`.

## Safety

- A device that is not paired can only ask to pair. Both screens show the same code; compare it before you accept.
- Over Wi-Fi everything is encrypted, and a paired device must prove it has the same key every time.
- Over Bluetooth the KDE Connect protocol shows a key without proving it. So a device is trusted there only when it comes from the Bluetooth address it was paired from, over a bonded connection.
- The service runs as you, never as root. Its key is in `~/.local/share/toren-connect`, readable only by you.

## Building

    cargo build --release
    cargo test

`tests/kdeconnect.sh BINARY` tests it against the real KDE Connect, in Docker.

## License

MIT. Written from how the protocol works, without code from KDE Connect.
