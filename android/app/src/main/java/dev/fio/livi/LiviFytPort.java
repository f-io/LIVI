// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.util.Log;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/**
 * One of the pseudo-terminals FYT's {@code blink} daemon relays its Bluetooth module to, as CRLF
 * text lines. A shell copies the terminal to this process; it is restarted when it ends.
 */
final class LiviFytPort {
    interface Lines {
        /** The port is open; the module now listens. */
        void opened();

        /** One line from the module, trimmed and uppercased. */
        void line(String line);

        /** The port closed; whatever ran over it is gone. */
        void closed();
    }

    private static final String TAG = "livi";
    private static final String PID_TAG = "BLINKBRIDGE_PID ";
    private static final String ERR_TAG = "BLINKBRIDGE_ERR ";
    private static final long REOPEN_MS = 5_000;

    private final String port;
    private final String guard;
    private final boolean rootOnly;
    private final Lines lines;
    private volatile Process bridge;
    private volatile OutputStream out;

    /**
     * @param guard shell run as root before the port is opened; exits non-zero with an
     *     {@code err} line when the vendor client still owns the port
     * @param rootOnly skip opening the port as the app, for ports whose vendor client only root
     *     can see and stop
     */
    LiviFytPort(String port, String guard, boolean rootOnly, Lines lines) {
        this.port = port;
        this.guard = guard;
        this.rootOnly = rootOnly;
        this.lines = lines;
    }

    static String err(String message) {
        return "echo \"" + ERR_TAG + message + "\"";
    }

    void start(String name) {
        Thread running = new Thread(this::run, name);
        running.setDaemon(true);
        running.start();
    }

    /** Writes [text] to the module as it is; a failed write restarts the bridge. */
    void send(String text) {
        OutputStream stream = out;
        if (stream == null) {
            return;
        }
        synchronized (this) {
            try {
                stream.write(text.getBytes(StandardCharsets.US_ASCII));
                stream.flush();
            } catch (IOException e) {
                Log.w(TAG, "[fyt] cannot write to " + port + ": " + e);
                Process process = bridge;
                if (process != null) {
                    process.destroy();
                }
            }
        }
    }

    private void run() {
        boolean root = rootOnly;
        while (true) {
            boolean opened = serve(root ? new String[] {"su", "-c", guard + "\n" + bridgeScript(port)}
                    : new String[] {"sh", "-c", bridgeScript(port)});
            if (!opened && !root) {
                Log.i(TAG, "[fyt] " + port + " is not open to the app, trying root");
                root = true;
                continue;
            }
            try {
                Thread.sleep(REOPEN_MS);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    /** Runs one bridge until it ends. Returns whether it opened the port. */
    private boolean serve(String[] command) {
        Process process;
        try {
            process = new ProcessBuilder(command).redirectErrorStream(true).start();
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + command[0] + ": " + e);
            return false;
        }
        bridge = process;
        out = process.getOutputStream();
        boolean opened = false;
        try (BufferedReader reader = new BufferedReader(
                new InputStreamReader(process.getInputStream(), StandardCharsets.ISO_8859_1))) {
            String line;
            while ((line = reader.readLine()) != null) {
                if (line.startsWith(PID_TAG)) {
                    opened = true;
                    Log.i(TAG, "[fyt] " + port + " is open");
                    lines.opened();
                } else if (line.startsWith(ERR_TAG)) {
                    Log.w(TAG, "[fyt] " + line.substring(ERR_TAG.length()));
                } else {
                    // DUDUOS sets IUCLC on the terminals, so lines may arrive lowercased.
                    String trimmed = line.trim().toUpperCase(Locale.ROOT);
                    if (!trimmed.isEmpty()) {
                        lines.line(trimmed);
                    }
                }
            }
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + e);
        } finally {
            lines.closed();
            out = null;
            bridge = null;
            process.destroy();
        }
        Log.i(TAG, "[fyt] the bridge on " + port + " ended");
        return opened;
    }

    // Toybox's `stty raw` on FYT leaves IUCLC, ICRNL, IXON/IXOFF and OPOST on, which lowercases
    // and rewrites the daemon's lines, so every transformation is named.
    static String bridgeScript(String port) {
        return String.join("\n",
                "P=$(readlink -f " + port + ")",
                "if [ ! -c \"$P\" ]; then " + err("not a character device: $P") + "; exit 3; fi",
                "OLD=$(stty -g < \"$P\") || { " + err("cannot read the tty mode") + "; exit 4; }",
                "R=",
                "cleanup() {",
                "  trap - EXIT HUP INT TERM",
                "  if [ -n \"$R\" ]; then kill \"$R\" 2>/dev/null; wait \"$R\" 2>/dev/null; fi",
                "  stty \"$OLD\" < \"$P\" 2>/dev/null",
                "}",
                "trap cleanup EXIT HUP INT TERM",
                "stty raw -echo -iuclc -icrnl -inlcr -igncr -ixon -ixoff -opost < \"$P\""
                        + " || { " + err("stty failed") + "; exit 5; }",
                "exec 3<>\"$P\" || { " + err("cannot open $P") + "; exit 6; }",
                "cat <&3 &",
                "R=$!",
                "echo \"" + PID_TAG + "$R\"",
                "cat >&3");
    }

    /** [bytes] as [prefix] lines of at most [perLine] bytes each, in uppercase hex. */
    static String encode(String prefix, byte[] bytes, int offset, int length, int perLine) {
        StringBuilder text = new StringBuilder();
        for (int at = offset; at < offset + length; at += perLine) {
            text.append(prefix);
            for (int i = at; i < Math.min(at + perLine, offset + length); i++) {
                text.append(String.format(Locale.ROOT, "%02X", bytes[i] & 0xFF));
            }
            text.append("\r\n");
        }
        return text.toString();
    }

    /** {@code AABBCCDDEEFF} as {@code AA:BB:CC:DD:EE:FF}, or null. */
    static String address(String hex) {
        if (hex.length() != 12 || hex(hex) == null) {
            return null;
        }
        // Built by hand: Android's regex engine splits "(?<=\\G..)" only once.
        String upper = hex.toUpperCase(Locale.ROOT);
        StringBuilder mac = new StringBuilder(17);
        for (int i = 0; i < 12; i += 2) {
            if (i > 0) {
                mac.append(':');
            }
            mac.append(upper, i, i + 2);
        }
        return mac.toString();
    }

    static byte[] hex(String text) {
        if (text.length() % 2 != 0) {
            return null;
        }
        byte[] out = new byte[text.length() / 2];
        for (int i = 0; i < out.length; i++) {
            int high = Character.digit(text.charAt(i * 2), 16);
            int low = Character.digit(text.charAt(i * 2 + 1), 16);
            if (high < 0 || low < 0) {
                return null;
            }
            out[i] = (byte) ((high << 4) | low);
        }
        return out;
    }
}
