package io.github.toren_linux.connect

/** The Rust engine, the same one the computer runs. See phone/src/lib.rs. */
object Engine {
    init {
        System.loadLibrary("toren_phone")
    }

    @JvmStatic external fun start(config: String): String

    @JvmStatic external fun ask(question: String): String

    /** Waits for the next event. Null when nothing happened for a minute. */
    @JvmStatic external fun next(): String?

    /** Sends an open file and closes it. Returns when the computer has it. */
    @JvmStatic external fun sendFile(id: String, fd: Int, name: String, size: Long): String

    /** The engine's end of a Bluetooth connection, or -1. */
    @JvmStatic external fun bluetooth(address: String): Int
}
